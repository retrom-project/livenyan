"""Collect the selected browser dependency graph and license notices for livenyan-web."""
import json
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[1]


def dependency_graph(env=None):
    metadata = json.loads(
        subprocess.check_output(
            [
                "cargo",
                "metadata",
                "--locked",
                "--format-version=1",
                "--filter-platform",
                "wasm32-unknown-unknown",
            ],
            cwd=ROOT,
            env=env,
        )
    )
    tree = (
        subprocess.check_output(
            [
                "cargo",
                "tree",
                "--locked",
                "-p",
                "livenyan-web",
                "--target",
                "wasm32-unknown-unknown",
                "--prefix",
                "none",
                "--format",
                "{p}",
            ],
            cwd=ROOT,
            env=env,
        )
        .decode()
    )
    selected = {
        tuple(line.removesuffix(" (*)").split()[:2])
        for line in tree.splitlines()
        if line.strip()
    }
    return sorted(
        (p for p in metadata["packages"] if (p["name"], "v" + p["version"]) in selected),
        key=lambda p: (p["name"], p["version"]),
    )


def write_notices(output: Path, packages):
    sections = [(ROOT / "RETROM-NOTICES.md").read_text()]
    texts = {}
    sections.append(
        "## Locked browser dependencies (normal and build graph)\n\n"
        "These are selected build inputs, not a claim that host build tools are linked into Wasm.\n"
    )
    for package in packages:
        folder = Path(package["manifest_path"]).parent
        label = package["name"] + " " + package["version"]
        local = package["source"] is None
        license_name = package["license"] or ("GPL-3.0-or-later" if local else None)
        if not license_name:
            raise ValueError("LIVENYAN_LICENSE_UNDECLARED: " + label)
        source = (
            f'https://crates.io/api/v1/crates/{package["name"]}/{package["version"]}/download'
            if (package["source"] or "").startswith("registry+")
            else package["source"] or "this source archive"
        )
        sections.append(f"### {label}\n\nLicense: {license_name}\n\nSource: {source}\n")
        licenses = [
            p
            for p in folder.rglob("*")
            if p.is_file()
            and p.name.upper().startswith(("LICENSE", "COPYING", "COPYRIGHT", "NOTICE", "UNLICENSE"))
            and not any(part in (".git", "node_modules", "target", "build", "dist") for part in p.parts)
        ]
        if package.get("license_file"):
            lf = folder / package["license_file"]
            if lf.is_file():
                licenses.append(lf)
        if not licenses and local:
            licenses = [ROOT / "LICENSE"]
        for path in sorted(set(licenses)):
            try:
                data = path.read_text(encoding="utf-8", errors="replace")
            except OSError:
                continue
            key = next((k for k, v in texts.items() if v == data), None)
            if key is None:
                key = (
                    label + "/" + path.relative_to(folder).as_posix()
                    if path.is_relative_to(folder)
                    else path.name
                )
                texts[key] = data
            sections.append("License text: " + key + "\n")
    for name, data in sorted(texts.items()):
        sections.append(f"## License text: {name}\n\n```text\n{data.rstrip()}\n```\n")
    output.write_text("\n".join(sections))
