#!/usr/bin/env python3
"""update_gpui.py — cross-platform GPUI frontend updater / patcher (Windows + Linux).

Designed to live in a SingleText variant root (e.g. rust_8961) next to build.py,
and to be copyable into older variants (rust_llamacpp_FFI_87, rust_896_logit, ...)
unchanged: every path is derived from this file's own location.

What it does
------------
  doctor    Read-only diagnostics: toolchain, git state, git-dep audit,
            Cargo.lock rev report, fold-patch necessity, README_GPUI_important
            sections 8 + 9 startup wiring. Makes no changes.
  update    The full local routine:
              1. ensure a Rust toolchain (optionally install rustup)
              2. git pull --ff-only (refuses on a dirty tree unless allowed)
              3. cargo fetch / optional cargo update (with lock restore on failure)
              4. apply the gpui-component fold patch IF this frontend needs it
              5. cargo check (and optionally build) the gpui-frontend
  patch     Apply the legacy gpui-component fold patch only
            (InputState::folded_ranges / set_folded / offset_y — the Python port
            of rust_llamacpp_FFI_87's apply-gpui-fold-patch.ps1). Idempotent,
            rebuilds state.rs from cargo's pristine git db, then
            cargo clean -p gpui-component. Only needed by frontends that call
            those methods (rust_8961 does NOT).
  pin       Pin one git dependency (gpui | gpui_platform | gpui-component) to a
            rev. EMERGENCY compatibility tool for when upstream moves; README
            section 7 forbids pins in normal operation because gpui-component's
            own git source must unify to the SAME zed commit — if you pin one
            zed-sourced crate you must pin gpui and gpui_platform to the same
            zed rev too, or cargo reports "multiple versions of crate gpui".
  unpin     Restore gpui-frontend/Cargo.toml from the pin backup.

Typical usage
-------------
  python update_gpui.py doctor
  python update_gpui.py update --build
  python update_gpui.py update --features http-api
  python update_gpui.py update --update-deps          # deliberate dep bump
  python update_gpui.py patch                         # only for old variants
  python update_gpui.py pin gpui-component 95ce574d8a0da8b8abcdabcdabcdabcdabcdabcd

Exit codes: 0 ok, 2 usage, 3 pull failed, 4 dirty tree, 5 cargo check failed,
6 toolchain missing, 7 patch prerequisites missing.

Upstream watch (recorded 2027-01-01): github.com/longbridge/gpui-component now
redirects to longbridge/gpui-kit (repository renamed; the old URL keeps working
via the redirect). gpui-kit's main branch pins gpui 0.3.0 published from the
standalone zed-industries/gpui repository and has reorganized its input-state
sources (crates/component/src/input/state.rs is now a thin dispatch layer).
Unpinned git tracking can therefore break after a deliberate cargo update;
keep Cargo.lock as the working pin, update deliberately, and use `pin` only on
a verified breakage.
"""
from __future__ import annotations

import argparse
import os
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.request
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
FRONTEND_DIR = SCRIPT_DIR / "gpui-frontend"
FRONTEND_MANIFEST = FRONTEND_DIR / "Cargo.toml"
FRONTEND_SRC = FRONTEND_DIR / "src"
CARGO_LOCK = FRONTEND_DIR / "Cargo.lock"
BUILD_PY = SCRIPT_DIR / "build.py"
PIN_BACKUP = FRONTEND_MANIFEST.with_name("Cargo.toml.bak-unpin")
LOCK_BACKUP = CARGO_LOCK.with_name("Cargo.lock.bak-update")
MARKER_FILE = SCRIPT_DIR / ".gpui_fold_patch_marker"

ZED_GIT = "https://github.com/zed-industries/zed"
COMPONENT_GIT = "https://github.com/longbridge/gpui-component"
GIT_DEP_CRATES = ("gpui", "gpui_platform", "gpui-component")

# Tokens whose presence in a frontend source means the legacy fold patch is
# required (methods that upstream gpui-component does not expose publicly).
FOLD_PATCH_TOKENS = ("folded_ranges", "set_folded", "offset_y")
PATCHED_METHOD_SIGS = (
    "pub fn folded_ranges(",
    "pub fn set_folded(",
    "pub fn offset_y(",
)
FOLD_ANCHOR = "pub fn set_scroll_offset("

# Verbatim method bodies inserted after the anchor (port of apply-gpui-fold-patch.ps1).
FOLD_INSERT_LINES = [
    "    /// Returns all currently folded ranges.",
    "    pub fn folded_ranges(&self) -> &[crate::input::display_map::FoldRange] {",
    "        self.display_map.folded_ranges()",
    "    }",
    "",
    "    /// Set the fold state for a fold candidate at the given start_line.",
    "    pub fn set_folded(",
    "        &mut self,",
    "        start_line: usize,",
    "        folded: bool,",
    "        _window: &mut Window,",
    "        cx: &mut Context<Self>,",
    "    ) {",
    "        self.display_map.set_folded(start_line, folded);",
    "        cx.notify();",
    "    }",
    "",
    "    /// Returns the Y coordinate (relative to the editor's top, i.e. in the",
    "    /// same space used for overlaying absolutely-positioned children) of the",
    "    /// given buffer byte `offset`, correctly accounting for folding and",
    "    /// scrolling. Returns `None` if the editor has not been laid out yet.",
    "    /// Used to anchor floating toolboxes to their source lines.",
    "    pub fn offset_y(&self, offset: usize) -> Option" + chr(60) + "gpui::Pixels" + chr(62) + " {",
    "        let (_, _, pos) = self.line_and_position_for_offset(offset);",
    "        pos.map(" + chr(124) + "p" + chr(124) + " p.y)",
    "    }",
    "",
]


def info(msg: str) -> None:
    print(f"[update-gpui] {msg}")


def warn(msg: str) -> None:
    print(f"[update-gpui] WARNING: {msg}", file=sys.stderr)


def fail(msg: str, code: int) -> None:
    warn(msg)
    sys.exit(code)


def read_text(path: Path) -> str:
    try:
        return path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return ""


def run_cmd(args, cwd: Path | None = None, quiet: bool = False) -> int:
    if not quiet:
        info("$ " + " ".join(str(a) for a in args))
    try:
        proc = subprocess.run([str(a) for a in args], cwd=str(cwd) if cwd else None)
    except FileNotFoundError:
        warn(f"command not found: {args[0]}")
        return 127
    return proc.returncode


def run_cmd_out(args, cwd: Path | None = None) -> str:
    try:
        proc = subprocess.run(
            [str(a) for a in args], cwd=str(cwd) if cwd else None,
            capture_output=True, text=True,
        )
    except FileNotFoundError:
        return ""
    return proc.stdout


# ---------------------------------------------------------------- toolchain --

def cargo_home() -> Path:
    env = os.environ.get("CARGO_HOME")
    return Path(env) if env else Path.home() / ".cargo"


def find_tool(name: str) -> Path | None:
    exe = name + (".exe" if os.name == "nt" else "")
    found = shutil.which(name)
    if found:
        return Path(found)
    candidate = cargo_home() / "bin" / exe
    return candidate if candidate.is_file() else None


def tool_version(path: Path) -> str:
    out = run_cmd_out([path, "--version"])
    return out.strip().splitlines()[0] if out.strip() else "(version unknown)"


def install_rustup() -> bool:
    home = cargo_home()
    home.mkdir(parents=True, exist_ok=True)
    ok = False
    try:
        if os.name == "nt":
            init = home / "bin" / "rustup-init.exe"
            init.parent.mkdir(parents=True, exist_ok=True)
            info("downloading rustup-init.exe ...")
            for url in (
                "https://win.rustup.rs/x86_64",
                "https://static.rust-lang.org/rustup/dist/x86_64-pc-windows-msvc/rustup-init.exe",
            ):
                try:
                    urllib.request.urlretrieve(url, init)
                    break
                except OSError as exc:
                    warn(f"download failed ({url}): {exc}")
            else:
                ok = False
            if init.is_file():
                ok = run_cmd([init, "-y", "--default-toolchain", "stable"]) == 0
        else:
            script = home / "rustup-init.sh"
            info("downloading rustup-init.sh ...")
            with urllib.request.urlopen("https://sh.rustup.rs") as resp:
                script.write_bytes(resp.read())
            ok = run_cmd(["sh", str(script), "-y", "--default-toolchain", "stable"]) == 0
    finally:
        bin_dir = home / "bin"
        if bin_dir.is_dir():
            os.environ["PATH"] = str(bin_dir) + os.pathsep + os.environ.get("PATH", "")
    return ok


def ensure_toolchain(install_if_missing: bool) -> Path | None:
    cargo = find_tool("cargo")
    if cargo is None and install_if_missing:
        info("no cargo found - installing rustup (stable toolchain) ...")
        if install_rustup():
            cargo = find_tool("cargo")
    if cargo is None:
        warn("cargo was not found on this machine.")
        if os.name == "nt":
            warn("  install: download https://win.rustup.rs  (and Visual Studio C++ Build Tools)")
        else:
            warn("  install: curl https://sh.rustup.rs -sSf | sh -s -- -y")
        return None
    rustc = find_tool("rustc")
    info(f"cargo   : {tool_version(cargo)}")
    if rustc:
        info(f"rustc   : {tool_version(rustc)}")
    rustup = find_tool("rustup")
    if rustup:
        info(f"rustup  : {tool_version(rustup)}")
    else:
        warn("rustup not found; toolchain updates must be done manually.")
    return cargo


# ----------------------------------------------------------------- git state --

def git_run(args, cwd: Path | None = None, quiet: bool = False) -> int:
    if find_tool("git") is None:
        warn("git was not found on this machine; skipping git step.")
        return 127
    return run_cmd(["git", *args], cwd=cwd or SCRIPT_DIR, quiet=quiet)


def repo_status() -> dict:
    if not (SCRIPT_DIR / ".git").exists() and run_cmd_out(
        ["git", "rev-parse", "--is-inside-work-tree"], cwd=SCRIPT_DIR
    ).strip() != "true":
        return {"repo": False}
    branch = run_cmd_out(["git", "rev-parse", "--abbrev-ref", "HEAD"], cwd=SCRIPT_DIR).strip()
    commit = run_cmd_out(["git", "rev-parse", "--short", "HEAD"], cwd=SCRIPT_DIR).strip()
    origin = run_cmd_out(["git", "config", "--get", "remote.origin.url"], cwd=SCRIPT_DIR).strip()
    dirty = run_cmd_out(["git", "status", "--porcelain"], cwd=SCRIPT_DIR).splitlines()
    return {
        "repo": True, "branch": branch or "(detached)",
        "commit": commit, "origin": origin, "dirty": len(dirty),
        "dirty_files": [ln.strip() for ln in dirty][:20],
    }


# -------------------------------------------------------- manifest / lock -----

def parse_git_deps(text: str) -> list:
    deps = []
    for line in text.splitlines():
        m = re.match(r'^\s*([A-Za-z0-9_-]+)\s*=\s*\{', line)
        if not m:
            continue
        crate = m.group(1)
        git_m = re.search(r'git\s*=\s*"([^"]+)"', line)
        if not git_m:
            continue
        rev_m = re.search(r'rev\s*=\s*"([0-9a-f]+)"', line)
        deps.append({
            "crate": crate, "git": git_m.group(1),
            "rev": rev_m.group(1) if rev_m else None,
        })
    return deps


def lock_git_revs() -> dict:
    """crate name -> (git url, full rev sha) for our git dependencies."""
    revs: dict = {}
    current = None
    if not CARGO_LOCK.is_file():
        return revs
    src_re = re.compile(r'^source = "git\+([^"?#]+)(?:\?[^"]*)?#([0-9a-f]{7,64})"')
    name_re = re.compile(r'^name = "([^"]+)"')
    for line in read_text(CARGO_LOCK).splitlines():
        if line.startswith("[[package]]"):
            current = None
            continue
        m = name_re.match(line)
        if m:
            current = m.group(1)
            continue
        m = src_re.match(line)
        if m and current in GIT_DEP_CRATES:
            revs[current] = (m.group(1), m.group(2))
    return revs


def locate_checkout_state_rs(rev: str) -> Path | None:
    """Find gpui-component's input/state.rs inside cargo's git checkouts."""
    short = rev[:7]
    checkouts = cargo_home() / "git" / "checkouts"
    if not checkouts.is_dir():
        return None
    for pkg_dir in sorted(checkouts.iterdir()):
        if "gpui-component" not in pkg_dir.name:
            continue
        rev_dir = pkg_dir / short
        if not rev_dir.is_dir():
            continue
        for rel in (
            "crates/ui/src/input/state.rs",            # pre-rename layout
            "crates/component/src/input/state.rs",     # gpui-kit layout
        ):
            candidate = rev_dir / rel
            if candidate.is_file():
                return candidate
        # last resort: any input/state.rs under the checkout
        for candidate in rev_dir.rglob("state.rs"):
            if "input" in candidate.parent.parts:
                return candidate
    return None


def checkout_git_dir(state_rs: Path) -> Path | None:
    """Derive the cargo git db dir for a checkout file (port of the PS1 path math)."""
    input_dir = state_rs.parent
    crate_dir = input_dir.parent.parent          # .../crates/ui or .../crates/component
    rev_dir = crate_dir.parent.parent            # .../<short>
    hash_dir = rev_dir.parent                    # .../<hash>
    checkouts_dir = hash_dir.parent              # .../checkouts
    git_dir = checkouts_dir.parent               # .../git
    db_dir = git_dir / "db" / hash_dir.name
    if not db_dir.exists():
        return None
    return db_dir / "git" if (db_dir / "git").exists() else db_dir


# ------------------------------------------------------------- fold patch -----

def frontend_needs_fold_patch() -> bool:
    if not FRONTEND_SRC.is_dir():
        return False
    token_re = re.compile(r'\b(folded_ranges|set_folded|offset_y)\b')
    for rs in FRONTEND_SRC.rglob("*.rs"):
        if token_re.search(read_text(rs)):
            return True
    return False


def splice_fold_methods(pristine_lines: list) -> list:
    start = None
    for i, line in enumerate(pristine_lines):
        if FOLD_ANCHOR in line:
            start = i
            break
    if start is None:
        raise RuntimeError("could not find the set_scroll_offset anchor in state.rs")
    depth = 0
    end = start
    for j in range(start, len(pristine_lines)):
        for ch in pristine_lines[j]:
            if ch == "{":
                depth += 1
            elif ch == "}":
                depth -= 1
        if depth == 0:
            end = j
            break
    out = pristine_lines[: end + 1] + FOLD_INSERT_LINES + pristine_lines[end + 1:]
    return out


def apply_fold_patch() -> int:
    info("fold patch: checking ...")
    if not frontend_needs_fold_patch():
        info("fold patch: NOT required - this frontend does not call the patched "
             "InputState methods (folded_ranges / set_folded / offset_y).")
        return 0
    revs = lock_git_revs()
    if "gpui-component" not in revs:
        warn("fold patch: gpui-component rev not found in Cargo.lock - "
             "run `python update_gpui.py update` first (cargo fetch must run once).")
        return 7
    _, rev = revs["gpui-component"]
    short = rev[:7]
    state_rs = locate_checkout_state_rs(rev)
    if state_rs is None:
        warn(f"fold patch: checkout for rev {short} not found under "
             f"{cargo_home() / 'git' / 'checkouts'} - run cargo fetch first.")
        return 7

    git_spec = checkout_git_dir(state_rs)
    rel_path = state_rs.relative_to(state_rs.parent.parent.parent.parent).as_posix()
    pristine_text = ""
    if git_spec is not None:
        pristine_text = run_cmd_out(
            ["git", f"--git-dir={git_spec}", "show", f"{rev}:{rel_path}"]
        )
    if pristine_text.strip():
        info(f"fold patch: rebuilt pristine base from git db ({rel_path} @ {short})")
    else:
        warn("fold patch: could not read the pristine source from cargo's git db; "
             "falling back to the on-disk checkout as the base.")
        pristine_text = read_text(state_rs)
    pristine_lines = pristine_text.replace("\r\n", "\n").split("\n")

    desired_lines = splice_fold_methods(pristine_lines)
    desired_text = "\n".join(desired_lines)
    current_text = read_text(state_rs).replace("\r\n", "\n")

    if current_text == desired_text:
        if not MARKER_FILE.is_file() or MARKER_FILE.read_text(encoding="utf-8").strip() != short:
            MARKER_FILE.write_text(short, encoding="utf-8")
        info(f"fold patch: already correctly patched for rev {short} - nothing to do")
        return 0

    state_rs.write_text(desired_text, encoding="utf-8", newline="\n")
    info(f"fold patch: wrote patched {state_rs}")
    info("fold patch: cargo clean -p gpui-component (git crates fingerprint by rev, "
         "not mtime - a rewrite alone would leave a stale rlib)")
    if run_cargo(["clean", "-p", "gpui-component"], features=[]) != 0:
        warn("fold patch: cargo clean failed; delete the gpui-component build dir "
             "under CARGO_TARGET_DIR manually before the next build.")
    MARKER_FILE.write_text(short, encoding="utf-8")
    info(f"fold patch: done (rev {short})")
    return 0


# ------------------------------------------------------------- cargo runner --

def run_cargo(cargo_args: list, features: list) -> int:
    cargo = find_tool("cargo")
    if cargo is None:
        warn("cargo not found - cannot run: " + " ".join(cargo_args))
        return 6
    args = list(cargo_args)
    if features:
        args += ["--features", ",".join(features)]
    args += ["--manifest-path", str(FRONTEND_MANIFEST)]

    if BUILD_PY.is_file():
        # Reuse the variant's own build wrapper: it pins CARGO_TARGET_DIR to the
        # shared variant target/ and wraps vcvars64 on Windows.
        return run_cmd([sys.executable, str(BUILD_PY), *args], cwd=SCRIPT_DIR)
    os.environ["CARGO_TARGET_DIR"] = str(SCRIPT_DIR / "target")
    return run_cmd([cargo, *args], cwd=SCRIPT_DIR)


# ----------------------------------------------------------------- checks -----

def startup_wiring_report() -> dict:
    main_rs = FRONTEND_SRC / "main.rs"
    text = read_text(main_rs)
    return {
        "main_rs": main_rs,
        "stack_wrapper": ".stack_size(" in text and ".join()" in text,
        "stack_256mb": "256 * 1024 * 1024" in text,
        "root_in_cx_new": bool(re.search(r'cx\.new\(\|cx\|\s*Root::new\(', text)),
        "application_run": "application().run(" in text,
    }


def dep_audit_report() -> list:
    return parse_git_deps(read_text(FRONTEND_MANIFEST))


def patch_status_report() -> dict:
    needed = frontend_needs_fold_patch()
    revs = lock_git_revs()
    component = revs.get("gpui-component")
    patched_at = None
    state_rs = None
    if component:
        _, rev = component
        state_rs = locate_checkout_state_rs(rev)
        if state_rs is not None:
            text = read_text(state_rs)
            if all(sig in text for sig in PATCHED_METHOD_SIGS):
                patched_at = rev[:7]
    return {"needed": needed, "rev": component, "state_rs": state_rs, "patched_at": patched_at}


# ------------------------------------------------------------------ doctor ----

def doctor() -> int:
    info("=== doctor (read-only) ===")
    info(f"host    : {os.name} / python {sys.version.split()[0]}")

    cargo = find_tool("cargo")
    if cargo:
        info(f"cargo   : {tool_version(cargo)}")
    else:
        warn("cargo   : NOT FOUND (GPUI builds impossible) - see install hint in `update`")

    st = repo_status()
    if st["repo"]:
        info(f"repo    : branch {st['branch']} @ {st['commit']} "
             f"({st['dirty']} dirty file(s)); origin {st['origin'] or '(none)'}")
        if st["dirty"]:
            for f in st["dirty_files"]:
                info(f"          dirty: {f}")
    else:
        warn("repo    : not a git checkout; `update` will skip the pull step")

    for dep in dep_audit_report():
        state = f"rev {dep['rev'][:7]}" if dep["rev"] else "unpinned (tracks git default branch)"
        info(f"dep     : {dep['crate']} <- {dep['git']} [{state}]")
        if dep["git"].rstrip("/").endswith("gpui-component"):
            info("          note: upstream repo was renamed to longbridge/gpui-kit; "
                 "the URL still resolves via GitHub redirect")

    revs = lock_git_revs()
    if CARGO_LOCK.is_file():
        for crate in GIT_DEP_CRATES:
            if crate in revs:
                url, sha = revs[crate]
                info(f"lock    : {crate} @ {sha[:7]} ({url})")
            else:
                info(f"lock    : {crate}: no git source recorded")
    else:
        info("lock    : no Cargo.lock yet (first build resolves it)")

    ps = patch_status_report()
    if not ps["needed"]:
        info("patch   : fold patch NOT REQUIRED (frontend does not use the patched API)")
    elif ps["patched_at"]:
        info(f"patch   : fold patch ALREADY PRESENT for gpui-component rev {ps['patched_at']}")
    elif ps["state_rs"] is None:
        warn("patch   : fold patch REQUIRED but the git checkout is not fetched yet "
             "- run `python update_gpui.py update`")
    else:
        warn("patch   : fold patch REQUIRED - run `python update_gpui.py patch`")

    w = startup_wiring_report()
    if w["stack_wrapper"] and w["stack_256mb"]:
        info("startup : README section 8 (256 MB stack wrapper) present")
    else:
        warn("startup : README section 8 (Windows 256 MB stack wrapper) MISSING in main.rs")
    if w["root_in_cx_new"] and w["application_run"]:
        info("startup : README section 9 (Root::new wrapped in cx.new) present")
    else:
        warn("startup : README section 9 (Root::new wrapped in cx.new) MISSING in main.rs")

    info("=== verdict ===")
    info("next    : python update_gpui.py update [--build]")
    return 0


# ------------------------------------------------------------------ update ----

def cmd_update(opts) -> int:
    info("=== update ===")
    if ensure_toolchain(opts.install_toolchain) is None:
        return 6

    st = repo_status()
    if st["repo"] and not opts.skip_pull:
        if st["dirty"] and not opts.allow_dirty:
            warn("refusing to pull with a dirty working tree "
                 f"({st['dirty']} changed file(s)); commit/stash or pass --allow-dirty")
            return 4
        if git_run(["fetch", "origin"], quiet=True) != 0:
            warn("git fetch failed (offline?); continuing with the local state")
        if git_run(["pull", "--ff-only"]) != 0:
            warn("git pull --ff-only failed (diverged or detached HEAD); resolve manually")
            return 3

    if opts.update_deps and CARGO_LOCK.is_file():
        LOCK_BACKUP.write_bytes(CARGO_LOCK.read_bytes())
        info("backed up Cargo.lock before cargo update")

    if not opts.skip_patch:
        code = apply_fold_patch()
        if code != 0:
            return code

    features = [] if opts.features in ("", "none") else [
        f for f in opts.features.replace(",", " ").split() if f
    ]

    if opts.update_deps:
        if run_cargo(["update"], features=[]) != 0:
            warn("cargo update failed")
            return 5

    if CARGO_LOCK.is_file() and not opts.update_deps:
        if run_cargo(["fetch"], features=[]) != 0:
            warn("cargo fetch failed (offline?); the check step may fail")

    if not opts.skip_check:
        code = run_cargo(["check"], features=features)
        if code != 0:
            if opts.update_deps and LOCK_BACKUP.is_file():
                CARGO_LOCK.write_bytes(LOCK_BACKUP.read_bytes())
                warn("cargo check FAILED after cargo update - restored the previous "
                     "Cargo.lock so your working build is not broken.")
            warn("cargo check failed. If errors point into gpui / gpui-component "
                 "APIs, upstream moved: run `doctor`, then either re-pin the trio "
                 "(gpui + gpui_platform + gpui-component) with the `pin` mode or "
                 "restore Cargo.lock from Cargo.lock.bak-update.")
            return 5
        info("cargo check: OK")
        if opts.update_deps and LOCK_BACKUP.is_file():
            info("cargo update survived the check; lock backup kept at "
                 f"{LOCK_BACKUP.name}")

    if opts.build:
        if run_cargo(["build"], features=features) != 0:
            warn("cargo build failed")
            return 5
        info("cargo build: OK")

    info("=== update finished ===")
    return 0


# ---------------------------------------------------------- pin / unpin -------

def cmd_pin(crate: str, rev: str) -> int:
    if crate not in GIT_DEP_CRATES:
        fail(f"unknown crate {crate!r}; choose one of: {', '.join(GIT_DEP_CRATES)}", 2)
    if not re.fullmatch(r"[0-9a-f]{7,64}", rev):
        fail("rev must be a git commit sha (7..64 hex chars)", 2)
    text = read_text(FRONTEND_MANIFEST)
    if not text:
        fail(f"manifest not found: {FRONTEND_MANIFEST}", 2)
    if not PIN_BACKUP.exists():
        PIN_BACKUP.write_text(text, encoding="utf-8")
        info(f"backup written: {PIN_BACKUP.name}")

    changed = False
    out_lines = []
    for line in text.splitlines():
        if re.match(rf'^\s*{re.escape(crate)}\s*=\s*\{{', line):
            if 'rev = ' in line:
                new_line = re.sub(r'rev\s*=\s*"[0-9a-f]+"', f'rev = "{rev}"', line, count=1)
            else:
                new_line = re.sub(
                    r'(git\s*=\s*"[^"]+")', rf'\1, rev = "{rev}"', line, count=1)
            if new_line != line:
                changed = True
                info(f"pinned {crate} -> rev {rev}")
            out_lines.append(new_line)
        else:
            out_lines.append(line)
    if not changed:
        warn("no dependency line was changed (crate not a git dep, or already pinned)")
        return 0
    FRONTEND_MANIFEST.write_text("\n".join(out_lines) + "\n", encoding="utf-8", newline="\n")
    warn("README section 7 reminder: pins must unify to ONE gpui. If you pinned a "
         "zed-sourced crate (gpui / gpui_platform), pin the other one and "
         "gpui-component to compatible commits too, or cargo reports "
         "multiple versions of crate gpui.")
    warn("delete the pin (unpin) as soon as upstream is compatible again.")
    return 0


def cmd_unpin() -> int:
    if not PIN_BACKUP.exists():
        info("no pin backup found - nothing to restore")
        return 0
    FRONTEND_MANIFEST.write_text(PIN_BACKUP.read_text(encoding="utf-8"),
                                 encoding="utf-8", newline="\n")
    info(f"restored {FRONTEND_MANIFEST.name} from {PIN_BACKUP.name}")
    PIN_BACKUP.unlink()
    if run_cargo(["update"], features=[]) != 0:
        warn("cargo update after unpin failed; run it manually")
    return 0


# -------------------------------------------------------------------- main ----

def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(
        prog="update_gpui.py",
        description="Cross-platform GPUI frontend updater / patcher for SingleText variants.",
    )
    sub = p.add_subparsers(dest="cmd")

    sub.add_parser("doctor", help="read-only diagnostics (default)")

    up = sub.add_parser("update", help="pull + deps + patch-if-needed + check/build")
    up.add_argument("--build", action="store_true", help="full cargo build after check")
    up.add_argument("--features", default="http-api",
                    help="comma list of cargo features (default http-api; 'none' disables)")
    up.add_argument("--update-deps", action="store_true",
                    help="run cargo update (backs up Cargo.lock, restores it if check fails)")
    up.add_argument("--skip-pull", action="store_true", help="skip the git pull step")
    up.add_argument("--skip-patch", action="store_true", help="skip the fold-patch step")
    up.add_argument("--skip-check", action="store_true", help="skip cargo check")
    up.add_argument("--allow-dirty", action="store_true",
                    help="allow git pull with a dirty working tree")
    up.add_argument("--install-toolchain", action="store_true",
                    help="install rustup + stable toolchain if cargo is missing")

    sub.add_parser("patch", help="apply the legacy gpui-component fold patch (idempotent)")

    pin = sub.add_parser("pin", help="pin a git dependency to a rev (emergency)")
    pin.add_argument("crate", choices=list(GIT_DEP_CRATES))
    pin.add_argument("rev", help="commit sha (7..64 hex chars)")

    sub.add_parser("unpin", help="restore gpui-frontend/Cargo.toml from the pin backup")
    return p


def main(argv=None) -> int:
    parser = build_parser()
    opts = parser.parse_args(argv)
    cmd = opts.cmd or "doctor"

    if cmd == "doctor":
        return doctor()
    if cmd == "update":
        return cmd_update(opts)
    if cmd == "patch":
        return apply_fold_patch()
    if cmd == "pin":
        return cmd_pin(opts.crate, opts.rev)
    if cmd == "unpin":
        return cmd_unpin()
    parser.print_help()
    return 2


if __name__ == "__main__":
    sys.exit(main())
