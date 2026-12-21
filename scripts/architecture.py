"""Verify the resolved production boundary, not just manifest spellings."""

import json
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[1]
FIXTURE = ROOT / "fixtures" / "savant"
REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"
NEUTRAL = {"norte-core", "norte-types", "norte-macros", "norte-tools"}
NORTE_REV = "e9a9aebf177cfa7b9b7362bec2ae09851ef3a54d"
NORTH_REV = "90a2933a8c813df63a3504270f51ada2ff31e8f9"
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
                "north-extension-api": NORTH_REV,
                "north-inference-api": NORTH_REV,
                "north-selection": NORTH_REV,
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
    # Conversations boundaries: one production package owns the contract,
    # the JSONL backend and the native extension. It talks only to the
    # neutral native message types and the extension composition API; it must
    # not pull the runtime, daemon, extension host, stores, agent crates,
    # RAEP, ICR, or inference clients/transports into its production graph.
    by_name = {package["name"]: package for package in packages.values()}
    conversation_packages = sorted(
        name for name in by_name if name.startswith("north-conversations")
    )
    if conversation_packages != ["north-conversations"]:
        raise SystemExit(
            "Exactly one Conversations package is allowed: "
            + ", ".join(conversation_packages)
        )
    conversations = by_name["north-conversations"]
    direct_names = {
        edge["name"]
        for edge in conversations["dependencies"]
        if edge["kind"] is None or edge["kind"] == "build"
    }
    forbidden_names = {
        name
        for name in direct_names
        if name in {
            "north-daemon", "north-extension-host", "north-runtime",
            "north-agent-host", "north-agent-loop",
        }
        or name.startswith("north-store-")
        or name.startswith("raep-")
        or (name.split("-")[0] == "norte" and name not in NEUTRAL)
    }
    if forbidden_names:
        raise SystemExit(
            "north-conversations: forbidden dependencies: "
            + ", ".join(sorted(forbidden_names))
        )
    if not {"norte-core", "north-extension-api"} <= direct_names:
        raise SystemExit(
            "north-conversations: missing norte-core or north-extension-api"
        )
    features = conversations.get("features", {})
    if features.get("default") != ["jsonl"]:
        raise SystemExit("north-conversations: default feature must be jsonl")
    if "jsonl" not in features:
        raise SystemExit("north-conversations: missing jsonl feature")
    # The contract-only configuration must not pull the backend dependencies.
    contract_only = metadata(ROOT, ("--no-default-features",))
    contract_packages = {pkg["id"]: pkg for pkg in contract_only["packages"]}
    contract_nodes = {node["id"]: node for node in contract_only["resolve"]["nodes"]}
    member = next(
        pkg for pkg in contract_packages.values() if pkg["name"] == "north-conversations"
    )
    for edge in contract_nodes[member["id"]]["deps"]:
        if not any(kind["kind"] is None for kind in edge["dep_kinds"]):
            continue
        name = contract_packages[edge["pkg"]]["name"]
        if name in {"serde", "serde_json", "sha2", "toml", "tokio", "async-trait"}:
            raise SystemExit(
                f"north-conversations contract-only pulled backend dependency: {name}"
            )
    # Tool contribution contract: shared types only, independent of the
    # runtime, daemon, host registry, Conversations and storage backends.
    tools = by_name.get("north-tools")
    if tools is None:
        raise SystemExit("north-tools: workspace member missing")
    tool_direct = {
        edge["name"]
        for edge in tools["dependencies"]
        if edge["kind"] is None or edge["kind"] == "build"
    }
    tool_forbidden = {
        name
        for name in tool_direct
        if name in {"north-daemon", "north-extension-host", "north-runtime", "north-conversations"}
        or name.startswith("north-store-")
        or name.startswith("raep-")
        or (name.split("-")[0] == "norte" and name not in NEUTRAL)
    }
    if tool_forbidden:
        raise SystemExit(
            "north-tools: forbidden dependencies: " + ", ".join(sorted(tool_forbidden))
        )
    if not {"norte-core", "north-extension-api"} <= tool_direct:
        raise SystemExit("north-tools: missing norte-core or north-extension-api")
    if "north-tools" in {
        edge["name"]
        for edge in conversations["dependencies"]
        if edge["kind"] is None
    }:
        raise SystemExit("north-conversations must not depend on north-tools")
    # Agents: one package owning definitions, the registry contract and
    # consumer-scoped resolution. It consumes only public contracts and never
    # the runtime, daemon, extension host, stores, ICR, RAEP or HTTP clients.
    agent_packages = sorted(name for name in by_name if name.startswith("north-agents"))
    if agent_packages != ["north-agents"]:
        raise SystemExit(
            "Exactly one Agents package is allowed: " + ", ".join(agent_packages)
        )
    agents = by_name["north-agents"]
    agent_normal = {
        edge["name"]
        for edge in agents["dependencies"]
        if edge["kind"] is None or edge["kind"] == "build"
    }
    agent_dev = {
        edge["name"] for edge in agents["dependencies"] if edge["kind"] == "dev"
    }
    hard_forbidden = {
        "north-runtime", "north-daemon", "north-extension-host", "north-agent-host",
        "north-agent-loop", "north-conversations", "icr", "reqwest", "ureq", "curl",
    }
    def offending(names):
        return {
            name for name in names
            if name in hard_forbidden
            or name.startswith(("north-store-", "raep-"))
            or (name.split("-")[0] == "norte" and name not in NEUTRAL)
        }
    if offending(agent_normal):
        raise SystemExit(
            "north-agents: forbidden production dependencies: "
            + ", ".join(sorted(offending(agent_normal)))
        )
    if offending(agent_dev) - {"north-extension-host"}:
        raise SystemExit(
            "north-agents: forbidden dev dependencies: "
            + ", ".join(sorted(offending(agent_dev) - {"north-extension-host"}))
        )
    if not {"norte-core", "north-extension-api", "north-inference-api"} <= agent_normal:
        raise SystemExit(
            "north-agents: missing Norte, extension or inference API contract"
        )
    features = agents.get("features", {})
    if features.get("default") != ["native"]:
        raise SystemExit("north-agents: default feature must be native")
    native = set(features.get("native", []))
    for dependency in ("async-trait", "serde", "serde_ignored", "tokio", "toml"):
        if f"dep:{dependency}" not in native:
            raise SystemExit(f"north-agents: native must enable {dependency}")
    contract_agents = next(
        pkg for pkg in contract_packages.values() if pkg["name"] == "north-agents"
    )
    for edge in contract_nodes[contract_agents["id"]]["deps"]:
        if not any(kind["kind"] is None for kind in edge["dep_kinds"]):
            continue
        name = contract_packages[edge["pkg"]]["name"]
        if name in {"serde", "serde_ignored", "toml", "tokio", "async-trait"}:
            raise SystemExit(
                f"north-agents contract-only pulled native dependency: {name}"
            )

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
    for path in (ROOT / "crates" / "north-agents" / "src").rglob("*.rs"):
        if b"#[cfg(test)]" in path.read_bytes():
            raise SystemExit(f"{path}: tests must live under tests/")
