//! Explorer attach view module for the SingleText engine.

pub mod file_blocks;
pub mod signatures;
pub mod store;
pub mod engine;
pub mod fs_scan;

pub use file_blocks::{ext_for, lang_for_ext, is_binary_content, fence_for, build_chunk, chunk_span, insertion_for, snap_outside_blocks, ChunkSpan, MediaRef, find_media_references};
pub use signatures::{supports_signatures, extract_signatures};
pub use store::{Attachment, AttachmentStore};
pub use engine::{ExplorerEngine, OpResult, MODE_NONE, MODE_FULL, MODE_SIGNATURE, MODE_MIXED};
pub use fs_scan::{FsEntry, list_dir};
