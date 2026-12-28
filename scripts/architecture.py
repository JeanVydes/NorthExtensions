"""Verify the resolved production boundary, not just manifest spellings."""

import json
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[1]
NEUTRAL = {"norte-core", "norte-types", "norte-macros", "norte-tools"}
NORTE_REV = "95bfe9b5372b59f4d1dd6dadec898fbe987f56bd"
NORTH_REV = "fca05782d8c5103113da229e7ff6d723b1eda601"
RAEP_REV = "431789e63a08ce81c03c59f4d57a1fb0addc1c8f"
LOCAL_EXTENSIONS = {
    "north-agent-loop",
    "north-compaction",
    "north-conversations-jsonl",
    "north-filesystem",
    "north-shell",
}


def metadata(directory, mode=()):
    return json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version", "1", *mode],
        cwd=directory,
    ))


def normal_edges(package):
    return {
        edge["name"]: edge
        for edge in package["dependencies"]
        if edge["kind"] is None
    }


def verify(info, identities):
    packages = {package["id"]: package for package in info["packages"]}
    local_names = {packages[key]["name"] for key in info["workspace_members"]}
    if local_names != LOCAL_EXTENSIONS:
        raise SystemExit(
            "unexpected workspace extension set: " + ", ".join(sorted(local_names))
        )
    for package in info["packages"]:
        name = package["name"]
        source = package["source"]
        if name.split("-")[0] == "norte":
            expected = f"git+https://github.com/JeanVydes/Norte?rev={NORTE_REV}#{NORTE_REV}"
            if (package["version"], source) != ("0.1.0", expected):
                raise SystemExit(f"{name}: unexpected Norte SDK identity")
            if identities.setdefault(name, package["id"]) != package["id"]:
                raise SystemExit(f"{name}: multiple SDK identities")
        if name.startswith("north-") and source:
            expected = f"git+https://github.com/JeanVydes/North?rev={NORTH_REV}#{NORTH_REV}"
            if source != expected:
                raise SystemExit(f"{name}: unexpected North revision")
            if identities.setdefault(name, package["id"]) != package["id"]:
                raise SystemExit(f"{name}: multiple North identities")
        if name.startswith("raep-") and source:
            if not str(source).startswith(
                f"git+https://github.com/JeanVydes/RAEP?rev={RAEP_REV}"
            ):
                raise SystemExit(f"{name}: unexpected RAEP revision")
            if identities.setdefault(name, package["id"]) != package["id"]:
                raise SystemExit(f"{name}: multiple RAEP identities")


def check_optional_deps_in_native(loop):
    loop_features = loop.get("features", {})
    if loop_features.get("default") != ["native"]:
        raise SystemExit("north-agent-loop: default feature must be native")
    activated_features = set()
    activated_deps = set()
    pending = ["native"]
    while pending:
        feat = pending.pop()
        if feat in activated_features:
            continue
        activated_features.add(feat)
        for entry in loop_features.get(feat, []):
            if entry.startswith("dep:"):
                activated_deps.add(entry.removeprefix("dep:"))
            elif "/" in entry:
                target = entry.split("/", 1)[0]
                if not target.endswith("?"):
                    activated_deps.add(target)
            elif entry in loop_features:
                pending.append(entry)
    for edge in loop["dependencies"]:
        if edge["kind"] is not None or not edge["optional"]:
            continue
        key = edge.get("rename") or edge["name"]
        if key not in activated_deps:
            raise SystemExit(
                f"north-agent-loop: optional dependency outside native: {key}"
            )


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
        if (not browser_edge and name.split("-")[0] == "norte"
                and name not in NEUTRAL
                or not browser_edge and name in {
                    "north-daemon", "north-extension-host", "north-store-memory",
                    "north-store-sql", "reqwest", "ureq", "curl",
                }
                or name.startswith("north-store-")):
            raise SystemExit("Not an extension dependency: " + " -> ".join(chain))
        if key in seen:
            continue
        seen.add(key)
        for edge in nodes[key]["deps"]:
            if any(kind["kind"] != "dev" for kind in edge["dep_kinds"]):
                todo.append((edge["pkg"], chain))
    by_name = {package["name"]: package for package in packages.values()}

    # The standard north-* vocabulary (Agents, Tools, Conversations, Domain,
    # Extension API, Inference API, Operation API, Selection) is owned by
    # North. NorthExtensions contains only optional implementations and
    # behavior; local packages must not shadow those identities.
    for name in (
        "north-domain", "north-runtime", "north-extension-api",
        "north-inference-api", "north-operation-api", "north-selection",
        "north-agents", "north-tools", "north-conversations",
        "north-extension-host", "north-daemon",
        "north-store-memory", "north-store-sql",
    ):
        if name in by_name and by_name[name]["source"] is None:
            raise SystemExit(f"{name}: standard North package must not be local")

    loop_packages = sorted(
        name for name in by_name
        if name.startswith("north-agent-loop")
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
    for owner in (
        "north-agent-loop", "north-conversations", "north-tools", "north-shell",
    ):
        if "north-filesystem" in normal_edges(by_name[owner]):
            raise SystemExit(f"{owner} must discover providers through contracts")

    shell = by_name["north-shell"]
    shell_normal = normal_edges(shell)
    shell_forbidden = {
        name
        for name in shell_normal
        if name in {
            "north-agent-loop", "north-agents", "north-conversations",
            "north-conversations-jsonl", "north-compaction", "north-domain",
            "north-filesystem", "north-inference-api", "north-runtime",
            "north-daemon", "north-extension-host", "icr",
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

    fragmented = sorted(name for name in by_name if name.endswith("-contract"))
    if fragmented:
        raise SystemExit(
            "Fragmented contract-only crates are forbidden: " + ", ".join(fragmented)
        )

    compaction_packages = sorted(
        name for name in by_name
        if name.startswith("north-compaction")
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
        "north-agent-loop", "north-conversations", "north-domain",
        "north-extension-api", "north-inference-api", "north-operation-api",
        "norte-core",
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
            "north-agent-host", "north-compaction", "north-filesystem",
            "north-shell", "north-conversations-jsonl", "icr",
            "reqwest", "ureq", "curl",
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
    if not {
        "norte-core", "north-extension-api", "north-inference-api",
        "north-agents", "north-conversations", "north-tools", "north-domain",
    } <= set(loop_normal):
        raise SystemExit("north-agent-loop: missing public contract dependency")
    check_optional_deps_in_native(loop)

    # JSONL is only a Conversations backend implementation. It consumes North's
    # public standard contract and must not link runtime/daemon/agent code.
    jsonl = by_name["north-conversations-jsonl"]
    jsonl_direct = set(normal_edges(jsonl))
    jsonl_forbidden = {
        name
        for name in jsonl_direct
        if name in {
            "north-runtime", "north-daemon", "north-extension-host",
            "north-agent-loop", "north-agents", "north-tools", "north-compaction",
            "north-filesystem", "north-shell", "north-domain", "icr",
            "reqwest", "ureq", "curl",
        }
        or name.startswith(("north-store-", "raep-"))
        or (name.split("-")[0] == "norte" and name not in NEUTRAL)
    }
    if jsonl_forbidden:
        raise SystemExit(
            "north-conversations-jsonl: forbidden production dependencies: "
            + ", ".join(sorted(jsonl_forbidden))
        )
    if not {
        "north-conversations", "north-extension-api", "north-operation-api",
        "norte-core",
    } <= jsonl_direct:
        raise SystemExit(
            "north-conversations-jsonl: missing public Conversations contract"
        )


def check_wire_contract_deps(crate_names):
    """Ensure `north-agent-loop --no-default-features --features wire-contract`
    resolves no async runtime or North/Norte/RAEP dependencies."""
    forbidden = sorted(
        name
        for name in crate_names
        if name != "north-agent-loop"
        and (
            name in {"tokio", "tokio-util"}
            or name.startswith(("north-", "norte-", "raep-"))
        )
    )
    if forbidden:
        raise SystemExit(
            "north-agent-loop wire-contract pulls forbidden runtime/domain deps: "
            + ", ".join(forbidden)
        )


def verify_wire_contract_isolated(directory):
    output = subprocess.check_output(
        [
            "cargo",
            "tree",
            "-p",
            "north-agent-loop",
            "--locked",
            "--no-default-features",
            "--features",
            "wire-contract",
            "--edges",
            "normal",
            "--prefix",
            "none",
            "--format",
            "{p}",
        ],
        cwd=directory,
        text=True,
    )
    names = {
        line.split()[0]
        for line in output.splitlines()
        if line.strip()
    }
    check_wire_contract_deps(names)


if __name__ == "__main__":
    identities = {}
    for mode in ((), ("--all-features",), ("--no-default-features",)):
        workspace = metadata(ROOT, mode)
        production(workspace)
        verify(workspace, identities)
    verify_wire_contract_isolated(ROOT)
    if "norte-core" not in identities:
        raise SystemExit("Missing Norte SDK contracts")
    for path in (ROOT / "crates").rglob("*.rs"):
        relative = path.relative_to(ROOT)
        if "target" not in relative.parts and "src" in relative.parts:
            if len(path.read_bytes().splitlines()) > 300:
                raise SystemExit(f"{path}: production source limit is 300 lines")
