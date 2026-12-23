"""Verify the resolved production boundary, not just manifest spellings."""

import json
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[1]
NEUTRAL = {"norte-core", "norte-types", "norte-macros", "norte-tools"}
NORTE_REV = "20b032abee7b0e3379cb7bf15791fa6028b439b4"
NORTH_REV = "7c75acc7d46a418af6e9a15254fc298a937f8860"
RAEP_REV = "5c42b87a85cf28968bc4d3cbe611d9690a373d70"


def metadata(directory, mode=()):
    return json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version", "1", *mode],
        cwd=directory,
    ))


def verify(info, identities):
    for package in info["packages"]:
        name = package["name"]
        if name.split("-")[0] == "norte":
            expected_source = f"git+https://github.com/JeanVydes/Norte?rev={NORTE_REV}#{NORTE_REV}"
            if (package["version"], package["source"]) != ("0.1.0", expected_source):
                raise SystemExit(f"{name}: unexpected Norte SDK identity")
            if identities.setdefault(name, package["id"]) != package["id"]:
                raise SystemExit(f"{name}: multiple SDK identities")
        if name.startswith("north-") and package["source"]:
            expected = {
                "north-runtime": NORTH_REV,
                "north-extension-api": NORTH_REV,
                "north-extension-host": NORTH_REV,
                "north-inference-api": NORTH_REV,
                "north-operation-api": NORTH_REV,
                "north-selection": NORTH_REV,
            }.get(name)
            if expected and package["source"] != (
                f"git+https://github.com/JeanVydes/North?rev={expected}#{expected}"
            ):
                raise SystemExit(f"{name}: unexpected North revision")
            if identities.setdefault(name, package["id"]) != package["id"]:
                raise SystemExit(f"{name}: multiple North identities")
        if name.startswith("raep-") and package["source"]:
            if not str(package["source"]).startswith(
                f"git+https://github.com/JeanVydes/RAEP?rev={RAEP_REV}"
            ):
                raise SystemExit(f"{name}: unexpected RAEP revision")
            if identities.setdefault(name, package["id"]) != package["id"]:
                raise SystemExit(f"{name}: multiple RAEP identities")


def normal_edges(package):
    return {
        edge["name"]: edge
        for edge in package["dependencies"]
        if edge["kind"] is None
    }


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
                or not browser_edge and name in {"north-daemon", "reqwest", "ureq", "curl"}
                or name.startswith("north-store-")):
            raise SystemExit("Not an extension dependency: " + " -> ".join(chain))
        if key in seen:
            continue
        seen.add(key)
        for edge in nodes[key]["deps"]:
            if any(kind["kind"] != "dev" for kind in edge["dep_kinds"]):
                todo.append((edge["pkg"], chain))
    by_name = {package["name"]: package for package in packages.values()}

    # The Agent Loop: one package owning the loop contract and its native
    # execution. It consumes public contracts only and never the runtime,
    # daemon, extension host, stores, RAEP or a provider adapter directly.
    loop_packages = sorted(
        name for name in by_name
        if name.startswith("north-agent-loop") and name != "north-agent-loop-contract"
    )
    if loop_packages != ["north-agent-loop"]:
        raise SystemExit(
            "Exactly one Agent Loop package is allowed: " + ", ".join(loop_packages)
        )
    filesystem = by_name["north-filesystem"]
    required = {"north-tools", "north-extension-api", "norte-core", "norte-tools"}
    direct = set(normal_edges(filesystem))
    if not required <= direct or direct - required - {"async-trait", "serde", "toml"}:
        raise SystemExit("north-filesystem: unexpected production dependencies")
    for owner in ("north-agent-loop", "north-agents", "north-conversations", "north-tools"):
        if "north-filesystem" in normal_edges(by_name[owner]):
            raise SystemExit(f"{owner} must discover providers through contracts")
    shell = by_name["north-shell"]
    shell_normal = normal_edges(shell)
    shell_forbidden = {
        name
        for name in shell_normal
        if name in {
            "north-agent-loop", "north-agents", "north-conversations", "north-filesystem",
            "north-runtime", "north-daemon", "north-extension-host", "icr",
            "reqwest", "ureq", "curl",
        }
        or name.startswith(("north-store-", "raep-"))
        or (name.split("-")[0] == "norte" and name not in NEUTRAL)
    }
    if shell_forbidden:
        raise SystemExit(
            "north-shell: forbidden production dependencies: "
            + ", ".join(sorted(shell_forbidden))
        )
    for owner in (
        "north-agent-loop", "north-agents", "north-conversations",
        "north-tools", "north-filesystem",
    ):
        if "north-shell" in normal_edges(by_name[owner]):
            raise SystemExit(f"{owner} must discover shell through contracts")
    # Public wire contracts are owned one-to-one by their extensions. They must
    # stay dependency-light so consuming a remote contract never links a
    # server implementation, store, tool provider or execution dependency.
    contracts = {
        "north-agent-loop-contract": {
            "allowed": {"schemars", "serde"},
            "owner": "north-agent-loop",
        },
        "north-compaction-contract": {
            "allowed": {"schemars", "serde"},
            "owner": "north-compaction",
        },
        "north-conversations-contract": {
            "allowed": {"schemars", "serde"},
            "owner": "north-conversations",
        },
        "north-shell-contract": {
            "allowed": {"norte-tools", "schemars", "serde", "thiserror", "uuid"},
            "owner": "north-shell",
        },
    }
    for contract_name, spec in contracts.items():
        package = by_name.get(contract_name)
        if package is None:
            raise SystemExit(f"missing public contract crate: {contract_name}")
        contract_direct = set(normal_edges(package))
        if contract_direct - spec["allowed"]:
            raise SystemExit(
                f"{contract_name}: unexpected production dependencies: "
                + ", ".join(sorted(contract_direct - spec["allowed"]))
            )
        if contract_name not in normal_edges(by_name[spec["owner"]]):
            raise SystemExit(
                f"{spec['owner']}: must depend on its public contract crate {contract_name}"
            )
    compaction_packages = sorted(
        name for name in by_name
        if name.startswith("north-compaction") and name != "north-compaction-contract"
    )
    if compaction_packages != ["north-compaction"]:
        raise SystemExit(
            "Exactly one Compaction package is allowed: " + ", ".join(compaction_packages)
        )
    compaction = by_name["north-compaction"]
    compaction_normal = normal_edges(compaction)
    compaction_forbidden = {
        name
        for name in compaction_normal
        if name in {
            "north-agents", "north-filesystem", "north-shell", "north-tools",
            "north-runtime", "north-daemon", "north-extension-host", "icr",
            "reqwest", "ureq", "curl",
        }
        or name.startswith(("north-store-", "raep-"))
        or (name.split("-")[0] == "norte" and name not in NEUTRAL)
    }
    if compaction_forbidden:
        raise SystemExit(
            "north-compaction: forbidden production dependencies: "
            + ", ".join(sorted(compaction_forbidden))
        )
    if not {
        "north-agent-loop", "north-conversations", "north-extension-api",
        "north-inference-api", "north-operation-api", "norte-core",
    } <= set(compaction_normal):
        raise SystemExit("north-compaction: missing public contract dependency")
    for owner in (
        "north-agent-loop", "north-agents", "north-conversations",
        "north-tools", "north-filesystem", "north-shell",
    ):
        if "north-compaction" in normal_edges(by_name[owner]):
            raise SystemExit(f"{owner} must discover compaction through contracts")
    loop = by_name["north-agent-loop"]
    loop_normal = normal_edges(loop)
    loop_forbidden = {
        name
        for name in loop_normal
        if name in {
            "north-runtime", "north-daemon", "north-extension-host",
            "north-agent-host", "icr", "reqwest", "ureq", "curl",
        }
        or name.startswith("north-store-")
        or name.startswith("raep-")
        or (name.split("-")[0] == "norte" and name not in NEUTRAL)
    }
    if loop_forbidden:
        raise SystemExit(
            "north-agent-loop: forbidden production dependencies: "
            + ", ".join(sorted(loop_forbidden))
        )
    if not {"norte-core", "north-extension-api", "north-inference-api",
            "north-agents", "north-conversations", "north-tools"} <= set(loop_normal):
        raise SystemExit("north-agent-loop: missing public contract dependency")
    loop_features = loop.get("features", {})
    if loop_features.get("default") != ["native"]:
        raise SystemExit("north-agent-loop: default feature must be native")
    for dependency, edge in (
        ("north-conversations", loop_normal.get("north-conversations")),
        ("north-agents", loop_normal.get("north-agents")),
    ):
        if edge is None:
            continue
        if edge["uses_default_features"] or edge["features"]:
            raise SystemExit(
                f"north-agent-loop: {dependency} must not enable its native backend"
            )
    # Conversations boundaries: one production package owns the contract,
    # the JSONL backend and the native extension. It talks only to the
    # neutral native message types and the extension composition API; it must
    # not pull the runtime, daemon, extension host, stores, agent crates,
    # RAEP, ICR, or inference clients/transports into its production graph.
    conversation_packages = sorted(
        name for name in by_name
        if name.startswith("north-conversations")
        and name != "north-conversations-contract"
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
            "north-agent-loop",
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
    # The contract-only configuration must not pull backend dependencies
    # through the package's own production edges. Workspace-wide feature
    # unification from test-only consumers is not an edge of this package.
    for name in ("serde_json", "sha2", "toml", "tokio", "async-trait"):
        edge = normal_edges(conversations).get(name)
        if edge is not None and not edge["optional"]:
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
    # Message evidence stores the public continuity and tool identity contracts.
    if not {"north-inference-api", "north-tools"} <= direct_names:
        raise SystemExit("north-conversations: missing evidence contracts")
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
        "north-runtime", "north-daemon", "north-extension-host",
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
    # Composed host tests build the generated daemon to verify Agents integration.
    allowed_test = {"north-extension-host"}
    if offending(agent_dev) - allowed_test:
        raise SystemExit(
            "north-agents: forbidden dev dependencies: "
            + ", ".join(sorted(offending(agent_dev) - allowed_test))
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
    # The loop's contract-only surface enables no native dependency: every
    # optional dependency is reachable only through the native feature.
    native = set(loop_features.get("native", []))
    for edge in loop["dependencies"]:
        if edge["kind"] is not None or not edge["optional"]:
            continue
        if f"dep:{edge['name']}" not in native:
            raise SystemExit(
                f"north-agent-loop: optional dependency outside native: {edge['name']}"
            )


if __name__ == "__main__":
    identities = {}
    for mode in ((), ("--all-features",), ("--no-default-features",)):
        workspace = metadata(ROOT, mode)
        production(workspace)
        verify(workspace, identities)
    if "norte-core" not in identities:
        raise SystemExit("Missing Norte SDK contracts")
    for path in (ROOT / "crates").rglob("*.rs"):
        if "target" not in path.relative_to(ROOT).parts and len(path.read_bytes().splitlines()) > 300:
            raise SystemExit(f"{path}: source limit is 300 lines")
    for path in (ROOT / "crates" / "north-agents" / "src").rglob("*.rs"):
        if b"#[cfg(test)]" in path.read_bytes():
            raise SystemExit(f"{path}: tests must live under tests/")
