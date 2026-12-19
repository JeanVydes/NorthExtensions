"""Verify the resolved production boundary, not just manifest spellings."""

import json
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[1]
FIXTURE = ROOT / "fixtures" / "savant"
REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"
NEUTRAL = {"norte-core", "norte-types", "norte-macros", "norte-tools"}
NORTE_REV = "e9a9aebf177cfa7b9b7362bec2ae09851ef3a54d"
NORTH_REV = "9302fa6bebc90bbdb2a09f0476833db3b2091201"
RAEP_REV = "5c42b87a85cf28968bc4d3cbe611d9690a373d70"


def metadata(directory, mode=()):
    return json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version", "1", *mode],
        cwd=directory,
    ))


def verify(info, identities, fixture):
    for package in info["packages"]:
        name = package["name"]
        if name.split("-")[0] == "norte":
            expected_source = f"git+https://github.com/JeanVydes/Norte?rev={NORTE_REV}#{NORTE_REV}"
            if (package["version"], package["source"]) != ("0.1.0", expected_source):
                raise SystemExit(f"{name}: unexpected Norte SDK identity")
            if identities.setdefault(name, package["id"]) != package["id"]:
                raise SystemExit(f"{name}: multiple SDK identities")
        if name.startswith("north-") and not fixture and package["source"]:
            expected = {
                "north-runtime": NORTH_REV,
                "north-store-memory": NORTH_REV,
            }.get(name)
            if expected and not str(package["source"]).startswith(
                f"git+https://github.com/JeanVydes/North?rev={expected}"
            ):
                raise SystemExit(f"{name}: unexpected North revision")
        if name.startswith("raep-") and not fixture and package["source"]:
            if not str(package["source"]).startswith(
                f"git+https://github.com/JeanVydes/RAEP?rev={RAEP_REV}"
            ):
                raise SystemExit(f"{name}: unexpected RAEP revision")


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
                or not browser_edge and name in {"north-daemon", "reqwest", "ureq", "curl"}
                or name.startswith("north-store-")):
            raise SystemExit("Not an extension dependency: " + " -> ".join(chain))
        if key in seen:
            continue
        seen.add(key)
        for edge in nodes[key]["deps"]:
            if any(kind["kind"] != "dev" for kind in edge["dep_kinds"]):
                todo.append((edge["pkg"], chain))
    host = next(
        package for package in packages.values()
        if package["name"] == "north-agent-host"
    )
    direct = {
        edge["name"]
        for edge in host["dependencies"]
        if edge["kind"] is None
    }
    forbidden = {
        "north-daemon",
        "north-store-memory",
        "north-conversations-jsonl",
        "norte",
        "url",
    }
    if direct & forbidden:
        raise SystemExit(
            "north-agent-host: forbidden normal dependencies: "
            + ", ".join(sorted(direct & forbidden))
        )
    if not {"norte-core", "norte-tools", "north-runtime"} <= direct:
        raise SystemExit("north-agent-host: missing neutral SDK/runtime dependencies")
    # Conversations boundaries: the domain crate is storage- and
    # serialization-free; the JSONL backend talks only to the domain
    # contract and neutral native message types. Neither may pull the
    # runtime, daemon, stores, agent crates, RAEP, ICR, or inference
    # clients/transports into the production graph.
    by_name = {package["name"]: package for package in packages.values()}
    for crate_name, extra_forbidden in {
        "north-conversations": {
            "north-conversations-jsonl", "serde", "serde_json", "toml",
        },
        "north-conversations-jsonl": {
            "north-agent-host", "north-agent-loop",
        },
    }.items():
        crate = by_name.get(crate_name)
        if crate is None:
            raise SystemExit(f"{crate_name}: workspace member missing")
        direct_names = {
            edge["name"]
            for edge in crate["dependencies"]
            if edge["kind"] is None or edge["kind"] == "build"
        }
        forbidden_names = {
            name
            for name in direct_names
            if name in extra_forbidden
            or name in {"north-runtime", "north-daemon", "icr"}
            or name.startswith("north-store-")
            or name.startswith("raep-")
            or name.split("-")[0] == "norte"
            and name not in NEUTRAL
        }
        if forbidden_names:
            raise SystemExit(
                f"{crate_name}: forbidden dependencies: "
                + ", ".join(sorted(forbidden_names))
            )
    conversations = by_name["north-conversations"]
    conversation_direct = {
        edge["name"]
        for edge in conversations["dependencies"]
        if edge["kind"] is None
    }
    if "norte-core" not in conversation_direct:
        raise SystemExit("north-conversations: missing norte-core dependency")
if __name__ == "__main__":
    identities = {}
    for mode in ((), ("--all-features",), ("--no-default-features",)):
        workspace = metadata(ROOT, mode)
        production(workspace)
        verify(workspace, identities, False)
    fixture = metadata(FIXTURE, ("--all-features",))
    if Path(fixture["workspace_root"]) != FIXTURE:
        raise SystemExit("The integration fixture must be an independent workspace")
    verify(fixture, identities, True)
    fixture_packages = {pkg["name"]: pkg for pkg in fixture["packages"]}
    savant = fixture_packages.get("north-savant-smoke")
    if not savant:
        raise SystemExit("Missing Savant integration fixture")
    fixture_direct = {edge["name"] for edge in savant["dependencies"] if edge["kind"] is None}
    if not {"north-daemon", "north-store-memory", "norte"} <= fixture_direct:
        raise SystemExit("Savant fixture: missing concrete integration dependencies")
    if "norte-core" not in identities:
        raise SystemExit("Missing Norte SDK contracts")
    for path in sorted([*(ROOT / "crates").rglob("*.rs"), *(FIXTURE / "src").rglob("*.rs")]):
        if "target" not in path.relative_to(ROOT).parts and len(path.read_bytes().splitlines()) > 300:
            raise SystemExit(f"{path}: source limit is 300 lines")
