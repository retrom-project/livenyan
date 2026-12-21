"""Build the fixed LiveNyan Web ABI candidate and deterministic corresponding source archive."""
import gzip
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import urllib.request

from retrom_licenses import dependency_graph, write_notices

ROOT = Path(__file__).resolve().parents[1]
# Pinned static Regular-weight Noto Sans CJK SC (usWeightClass=400, non-variable).
# Variable-weight TTFs default to Thin (100) in ab_glyph because gvar axes are not applied.
FONT_COMMIT = "f8d157532fbfaeda587e826d4cd5b21a49186f7c"
FONT_SHA = "2c76254f6fc379fddfce0a7e84fb5385bb135d3e399294f6eeb6680d0365b74b"
FONT_LICENSE_SHA = "6a73f9541c2de74158c0e7cf6b0a58ef774f5a780bf191f2d7ec9cc53efe2bf2"
EXPECTED_WASM_BINDGEN = "wasm-bindgen 0.2.130"


def find_workspace_root() -> Path | None:
    for parent in ROOT.parents:
        if (parent / "tools" / "wasm-bindgen").is_dir():
            return parent
    for parent in ROOT.parents:
        if (parent / "project" / "retrom-runtime").is_dir():
            return parent
    return None


def build_env() -> dict[str, str]:
    env = dict(os.environ)
    ws = find_workspace_root()
    if ws is not None:
        rust_bin = ws / "tools/rustup-ethornell-1.100-linux-x64/toolchains/1.100.0-x86_64-unknown-linux-gnu/bin"
        if rust_bin.is_dir():
            env["PATH"] = f"{rust_bin}:{env.get('PATH', '')}"
    cargo_home = Path(env.get("CARGO_HOME", str(Path.home() / ".cargo"))).resolve()
    env["RUSTFLAGS"] = f"--remap-path-prefix={ROOT}=. --remap-path-prefix={cargo_home}=/cargo"
    return env


def find_wasm_bindgen() -> str:
    if os.environ.get("WASM_BINDGEN"):
        return os.environ["WASM_BINDGEN"]
    ws = find_workspace_root()
    if ws is not None:
        candidate = ws / "tools/wasm-bindgen/0.2.130-linux-x64/wasm-bindgen-0.2.130-x86_64-unknown-linux-musl/wasm-bindgen"
        if candidate.is_file():
            return str(candidate)
    return "wasm-bindgen"


def find_esbuild() -> str:
    if os.environ.get("ESBUILD"):
        return os.environ["ESBUILD"]
    local = ROOT / "platform/retrom/node_modules/.bin/esbuild"
    if local.is_file():
        return str(local)
    ws = find_workspace_root()
    if ws is not None:
        for rel in [
            "project/retrom-runtime/node_modules/.bin/esbuild",
            "project/retrom-core/ethornell-rs/platform/retrom/node_modules/.bin/esbuild",
        ]:
            cand = ws / rel
            if cand.is_file():
                return str(cand)
    found = shutil.which("esbuild")
    if found:
        return found
    raise FileNotFoundError("LIVENYAN_ESBUILD_NOT_FOUND")


def run(*args, env=None, **kwargs):
    return subprocess.run(args, cwd=ROOT, env=env, check=True, **kwargs)


def git(*args):
    if not (ROOT / ".git").exists():
        identity = json.loads((ROOT / ".retrom-source.json").read_text())
        dirty = identity["dirty"] or source_rows() != identity["rows"]
        return {
            ("branch", "--show-current"): identity["branch"],
            ("rev-parse", "HEAD"): identity["commit"],
            ("status", "--porcelain"): "modified source snapshot" if dirty else "",
        }[args]
    return subprocess.check_output(["git", *args], cwd=ROOT).decode().strip()


def digest(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def sources():
    if not (ROOT / ".git").exists():
        return json.loads((ROOT / ".retrom-source.json").read_text())["files"]
    return sorted(
        set(git("ls-files", "--cached", "--others", "--exclude-standard", "-z").split("\0")) - {""}
    )


def source_rows():
    rows = (
        {}
        if (ROOT / ".git").exists()
        else {r["path"]: r for r in json.loads((ROOT / ".retrom-source.json").read_text())["rows"]}
    )
    for name in sources():
        path = ROOT / name
        if path.is_file():
            rows[name] = {
                "path": name,
                "mode": "100755" if path.stat().st_mode & 0o111 else "100644",
                "sha256": digest(path),
            }
        else:
            rows.pop(name, None)
    return [rows[name] for name in sorted(rows)]


def tree_digest() -> str:
    return hashlib.sha256(
        json.dumps(source_rows(), sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode()
    ).hexdigest()


def fetch_verified(url: str, path: Path, expected: str, local_fallbacks: list[Path] | None = None):
    path.parent.mkdir(parents=True, exist_ok=True)
    if not path.exists() or digest(path) != expected:
        for fallback in local_fallbacks or []:
            if fallback.is_file() and digest(fallback) == expected:
                shutil.copyfile(fallback, path)
                break
    if not path.exists() or digest(path) != expected:
        with urllib.request.urlopen(url, timeout=60) as response:
            path.write_bytes(response.read())
    if digest(path) != expected:
        raise ValueError("LIVENYAN_BUILD_INPUT_HASH_MISMATCH:" + path.name)


def build_input(name: str) -> bool:
    if name.startswith(("target/", "build/", "dist/", "platform/retrom/node_modules/")):
        return False
    return name.startswith(
        ("src/", "crates/", "platform/retrom/", "tools/", ".github/rpg-runtime/", "tests/")
    ) or name in {
        "Cargo.toml",
        "Cargo.lock",
        "LICENSE",
        "retrom-fork.json",
        "RETROM.md",
        "RETROM-NOTICES.md",
        "README.md",
    }


def archive(output: Path, packages):
    files = [name for name in sources() if build_input(name) and (ROOT / name).is_file()]
    rows = source_rows()
    identity = {
        "files": files,
        "rows": rows,
        "branch": git("branch", "--show-current"),
        "commit": git("rev-parse", "HEAD"),
        "dirty": bool(git("status", "--porcelain")),
    }
    entries = {name: (ROOT / name, None) for name in files}
    entries[".retrom-source.json"] = (
        None,
        (json.dumps(identity, sort_keys=True, indent=2) + "\n").encode(),
    )
    for package in packages:
        if package["source"] is None:
            continue
        folder = Path(package["manifest_path"]).parent
        for path in sorted(folder.rglob("*")):
            if path.is_file() and not path.is_symlink():
                name = (
                    "dependency-sources/"
                    + package["name"]
                    + "-"
                    + package["version"]
                    + "/"
                    + path.relative_to(folder).as_posix()
                )
                entries[name] = (path, None)
    with (
        output.open("wb") as file,
        gzip.GzipFile(filename="", mode="wb", fileobj=file, mtime=0) as compressed,
        tarfile.open(fileobj=compressed, mode="w|") as tar,
    ):
        for name, (path, content) in sorted(entries.items()):
            content = content if content is not None else path.read_bytes()
            entry = tarfile.TarInfo("livenyan/" + name)
            entry.size = len(content)
            entry.mode = 0o755 if path and path.stat().st_mode & 0o111 else 0o644
            tar.addfile(entry, io.BytesIO(content))


def main():
    output = Path(sys.argv[1])
    if not output.is_absolute() or output.is_symlink() or (output.exists() and any(output.iterdir())):
        raise ValueError("LIVENYAN_EMPTY_ABSOLUTE_OUTPUT_REQUIRED")
    output.mkdir(parents=True, exist_ok=True)
    env = build_env()

    run("cargo", "test", "--locked", "--no-default-features", "--lib", env=env)

    source = tree_digest()

    ws = find_workspace_root()
    font_fallbacks = []
    license_fallbacks = []
    if ws is not None:
        font_fallbacks.append(ws / "project/retrom-core/ethornell-rs/dist/retrom-inputs/font/NotoSansSC.ttf")
        license_fallbacks.append(ws / "project/retrom-core/ethornell-rs/dist/retrom-inputs/font/OFL.txt")

    font_root = ROOT / "dist/retrom-inputs/font"
    font = font_root / "NotoSansSC.ttf"
    font_license = font_root / "OFL.txt"
    fetch_verified(
        f"https://raw.githubusercontent.com/notofonts/noto-cjk/{FONT_COMMIT}/Sans/OTF/SimplifiedChinese/NotoSansCJKsc-Regular.otf",
        font,
        FONT_SHA,
        font_fallbacks,
    )
    fetch_verified(
        f"https://raw.githubusercontent.com/notofonts/noto-cjk/{FONT_COMMIT}/Sans/LICENSE",
        font_license,
        FONT_LICENSE_SHA,
        license_fallbacks,
    )

    run(
        "cargo",
        "build",
        "--locked",
        "--release",
        "--target",
        "wasm32-unknown-unknown",
        "-p",
        "livenyan-web",
        "-j",
        os.environ.get("LIVENYAN_BUILD_JOBS", "6"),
        env=env,
    )

    bindgen = find_wasm_bindgen()
    bindgen_version = subprocess.check_output([bindgen, "--version"], env=env).decode().strip()
    if bindgen_version != EXPECTED_WASM_BINDGEN:
        raise ValueError(f"LIVENYAN_WASM_BINDGEN_VERSION_MISMATCH: {bindgen_version}")

    pkg_dir = ROOT / "build/retrom/pkg"
    pkg_dir.mkdir(parents=True, exist_ok=True)
    run(
        bindgen,
        str(ROOT / "target/wasm32-unknown-unknown/release/livenyan_web.wasm"),
        "--target",
        "web",
        "--out-dir",
        str(pkg_dir),
        env=env,
    )

    run("npm", "test", "--prefix", "platform/retrom", env=env)

    esbuild = find_esbuild()
    for entry, name in [("bridge.mjs", "livenyan.mjs"), ("worker.mjs", "livenyan-worker.mjs")]:
        run(
            esbuild,
            "platform/retrom/" + entry,
            "--bundle",
            "--format=esm",
            "--target=es2022",
            "--legal-comments=inline",
            "--minify",
            "--banner:js=/*! LiveNyan: GPL-3.0-or-later; see LICENSE, THIRD-PARTY-NOTICES.md and corresponding source. */",
            f"--outfile={output / name}",
            env=env,
        )

    shutil.copyfile(ROOT / "platform/retrom/audio-worklet.mjs", output / "audio-worklet.mjs")
    shutil.copyfile(pkg_dir / "livenyan_web_bg.wasm", output / "livenyan_bg.wasm")
    shutil.copyfile(font, output / "font.ttf")
    shutil.copyfile(font_license, output / "FONT-OFL.txt")
    shutil.copyfile(ROOT / "LICENSE", output / "LICENSE")

    packages = dependency_graph(env=env)
    write_notices(output / "THIRD-PARTY-NOTICES.md", packages)
    archive(output / "livenyan-source.tar.gz", packages)

    if tree_digest() != source:
        raise ValueError("LIVENYAN_SOURCE_CHANGED_DURING_BUILD")

    descriptor = {
        "schemaVersion": 1,
        "kind": "RETROM_CORE_CANDIDATE_V1",
        "coreId": "livenyan",
        "repository": "https://github.com/retrom-project/livenyan",
        "branch": git("branch", "--show-current"),
        "commit": git("rev-parse", "HEAD"),
        "dirty": bool(git("status", "--porcelain")),
        "sourceTreeSha256": source,
        "adapterAbi": "livenyan-host-v1",
        "files": [
            {"filename": p.name, "sizeBytes": p.stat().st_size, "sha256": digest(p)}
            for p in sorted(output.iterdir())
        ],
    }
    (output / "retrom-core-candidate.json").write_text(
        json.dumps(descriptor, sort_keys=True, indent=2) + "\n"
    )


if __name__ == "__main__":
    main()
