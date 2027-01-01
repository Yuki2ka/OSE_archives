// Faithful reproducer for the GGML_SCHED_MAX_SPLIT_INPUTS abort.
//
// Some GGUFs (e.g. gemma-4-E2B-it-qat-UD-Q4_K_XL) build a compute graph whose
// CPU<->GPU split produces a node with > GGML_SCHED_MAX_SPLIT_INPUTS cross-split
// inputs, tripping `GGML_ASSERT(n_inputs < GGML_SCHED_MAX_SPLIT_INPUTS)` (a hard
// abort) during `get_device_memory_data` at a PARTIAL offload level. Full-offload
// (ngl = N) and CPU-only (ngl = 0) never split the graph, so they are safe.
//
// Run:  cargo run --example verify_split -- <model.gguf> [max_ngl]
//
// Before the fix the process dies at the first partial ngl with the GGML assert.
// After raising GGML_SCHED_MAX_SPLIT_INPUTS in the rebuilt llama.cpp prebuilt,
// every partial level prints "OK".

use std::num::NonZeroU32;
use std::path::Path;

use llama_cpp_4::context::params::LlamaContextParams;
use llama_cpp_4::fit::get_device_memory_data;
use llama_cpp_4::model::params::LlamaModelParams;
use llama_cpp_4::LlamaBackend;
use llama_cpp_sys_4::GGML_LOG_LEVEL_ERROR;

fn main() {
	let path = match std::env::args().nth(1) {
		Some(p) => p,
		None => {
			eprintln!("usage: verify_split <model.gguf> [max_ngl]");
			std::process::exit(2);
		}
	};
	let max_ngl: u32 = std::env::args()
		.nth(2)
		.and_then(|s| s.parse().ok())
		.unwrap_or(24);

	let _backend = match LlamaBackend::init() {
		Ok(b) => b,
		Err(e) => {
			eprintln!("backend init failed: {:?}", e);
			std::process::exit(3);
		}
	};

	println!("probing {path} with partial offload levels 1..={max_ngl}");
	let mut any_ok = false;
	for ngl in 1..=max_ngl {
		let mp = LlamaModelParams::default().with_n_gpu_layers(ngl);
		let cp = LlamaContextParams::default().with_n_ctx(NonZeroU32::new(2048));
		match get_device_memory_data(Path::new(&path), &mp, &cp, GGML_LOG_LEVEL_ERROR) {
			Ok(r) => {
				any_ok = true;
				println!("  ngl={ngl:>3} OK  entries={}", r.entries.len());
			}
			Err(e) => println!("  ngl={ngl:>3} ERR {e:?}"),
		}
	}
	println!("done. any_ok={any_ok}");
}
