"""Unit tests for scripts/architecture.py feature-closure and contract checks."""

import unittest

import architecture


def make_loop(features, dependencies):
    return {"features": features, "dependencies": dependencies}


def opt_dep(name, rename=None):
    edge = {"name": name, "kind": None, "optional": True}
    if rename is not None:
        edge["rename"] = rename
    return edge


class OptionalDepsInNativeTests(unittest.TestCase):
    def test_accepts_direct_and_transitive_dep_syntax(self):
        pkg = make_loop(
            {
                "default": ["native"],
                "wire-contract": ["dep:schemars", "dep:serde"],
                "native": ["wire-contract", "dep:tokio"],
            },
            [opt_dep("schemars"), opt_dep("serde"), opt_dep("tokio")],
        )
        architecture.check_optional_deps_in_native(pkg)

    def test_accepts_renamed_and_implicit_feature_activation(self):
        pkg = make_loop(
            {
                "default": ["native"],
                "native": ["dep:my_alias", "codec/json"],
            },
            [opt_dep("real-pkg", rename="my_alias"), opt_dep("codec")],
        )
        architecture.check_optional_deps_in_native(pkg)

    def test_rejects_weak_only_activation(self):
        pkg = make_loop(
            {
                "default": ["native"],
                "native": ["codec?/json"],
            },
            [opt_dep("codec")],
        )
        with self.assertRaises(SystemExit) as ctx:
            architecture.check_optional_deps_in_native(pkg)
        self.assertIn("codec", str(ctx.exception))

    def test_rejects_optional_dep_outside_native(self):
        pkg = make_loop(
            {
                "default": ["native"],
                "extra": ["dep:rogue"],
                "native": ["dep:tokio"],
            },
            [opt_dep("tokio"), opt_dep("rogue")],
        )
        with self.assertRaises(SystemExit) as ctx:
            architecture.check_optional_deps_in_native(pkg)
        self.assertIn("rogue", str(ctx.exception))

    def test_rejects_non_native_default_feature(self):
        pkg = make_loop({"default": ["wire-contract"], "wire-contract": []}, [])
        with self.assertRaises(SystemExit) as ctx:
            architecture.check_optional_deps_in_native(pkg)
        self.assertIn("default feature must be native", str(ctx.exception))

    def test_handles_feature_cycles_without_looping(self):
        pkg = make_loop(
            {
                "default": ["native"],
                "native": ["a"],
                "a": ["b"],
                "b": ["a", "dep:tokio"],
            },
            [opt_dep("tokio")],
        )
        architecture.check_optional_deps_in_native(pkg)


class WireContractIsolationTests(unittest.TestCase):
    def test_accepts_pure_schema_and_serde_graph(self):
        architecture.check_wire_contract_deps(
            {"north-agent-loop", "schemars", "serde", "serde_json", "dyn-clone"}
        )

    def test_rejects_tokio_and_runtime_deps(self):
        for bad in ("tokio", "tokio-util", "north-conversations", "norte-core", "raep-server"):
            with self.subTest(bad=bad):
                with self.assertRaises(SystemExit) as ctx:
                    architecture.check_wire_contract_deps({"north-agent-loop", "serde", bad})
                self.assertIn(bad, str(ctx.exception))


if __name__ == "__main__":
    unittest.main()
