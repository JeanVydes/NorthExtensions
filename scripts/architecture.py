"""Verify the resolved production boundary, not just manifest spellings."""

import json
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[1]
FIXTURE = ROOT / "fixtures" / "savant"
REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"
NEUTRAL = {"norte-core", "norte-types", "norte-macros", "norte-tools"}


def metadata(directory):
    return json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version", "1", "--all-features"],
        cwd=directory,
    ))


def verify(info, identities):
    for package in info["packages"]:
        name = package["name"]
        if name.split("-")[0] == "norte":
            if (package["version"], package["source"]) != ("0.1.0", REGISTRY):
                raise SystemExit(f"{name}: expected the published Norte SDK 0.1.0")
            if identities.setdefault(name, package["id"]) != package["id"]:
                raise SystemExit(f"{name}: multiple SDK identities")


def production(info):
    packages = {pkg["id"]: pkg for pkg in info["packages"]}
    nodes = {node["id"]: node for node in info["resolve"]["nodes"]}
    todo = [(key, []) for key in info["workspace_members"]]
    seen = set()
    while todo:
        key, parents = todo.pop()
        package = packages[key]
        name = package["name"]
        chain = [*parents, name]
        # Check each incoming edge, even for an already visited child.
        browser_edge = (parents and (parents[-1], name) in {
            ("norte-tools", "norte-http"), ("norte-http", "reqwest"),
        })
        if (not browser_edge and name.split("-")[0] == "norte" and name not in NEUTRAL
                or Path(package["manifest_path"]).is_relative_to(ROOT / "fixtures")
                or not browser_edge and name in {"north-daemon", "reqwest", "ureq", "curl"}):
            raise SystemExit("Not an extension dependency: " + " -> ".join(chain))
        if key in seen:
            continue
        seen.add(key)
        for edge in nodes[key]["deps"]:
            if any(kind["kind"] != "dev" for kind in edge["dep_kinds"]):
                todo.append((edge["pkg"], chain))


if __name__ == "__main__":
    workspace = metadata(ROOT)
    production(workspace)
    fixture = metadata(FIXTURE)
    if Path(fixture["workspace_root"]) != FIXTURE:
        raise SystemExit("The integration fixture must be an independent workspace")
    identities = {}
    for graph in (workspace, fixture):
        verify(graph, identities)
    if "norte-core" not in identities:
        raise SystemExit("Missing Norte SDK contracts")
    for path in sorted([*(ROOT / "crates").rglob("*.rs"), *(FIXTURE / "src").rglob("*.rs")]):
        if "target" not in path.relative_to(ROOT).parts and len(path.read_bytes().splitlines()) > 300:
            raise SystemExit(f"{path}: source limit is 300 lines")
