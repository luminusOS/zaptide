"""Validate repository files without network access or credentials."""

import json
from pathlib import Path
import re
import shlex
import tomllib
import unittest
import xml.etree.ElementTree as ET

import yaml


ROOT = Path(__file__).resolve().parents[2]


def installs_mutter_devel(command):
    if "\n" in command.strip():
        return False
    lexer = shlex.shlex(command, posix=True, punctuation_chars=";&|<>()")
    lexer.whitespace_split = True
    tokens = list(lexer)
    return (
        tokens[:2] == ["dnf", "install"]
        and "mutter-devel" in tokens[2:]
        and not any(token[0] in ";&|<>()" for token in tokens)
    )


class RepositoryConfiguration(unittest.TestCase):
    def test_appimage_icon_does_not_require_svg_clipping(self):
        manifest = tomllib.loads((ROOT / "Cargo.toml").read_text())
        icon = ET.parse(ROOT / manifest["package"]["metadata"]["appimage"]["icon"])
        self.assertIsNone(icon.find(".//{*}clipPath"), "Qt SVG ignores clipping paths on KDE Plasma")

    def test_mutter_install_detection_rejects_other_commands_and_comments(self):
        self.assertTrue(installs_mutter_devel("dnf install -y mutter-devel"))
        for command in (
            "dnf install -y python3 # mutter-devel",
            "echo mutter-devel",
            "dnf install -y python3; echo mutter-devel",
            "# dnf install -y mutter-devel",
        ):
            with self.subTest(command=command):
                self.assertFalse(installs_mutter_devel(command))

    def test_sidebar_ci_installs_mutter_devel(self):
        workflow = yaml.safe_load((ROOT / ".github/workflows/ci.yml").read_text())
        steps = workflow["jobs"]["check"]["steps"]
        dependencies = next(step["run"] for step in steps if step.get("name") == "System dependencies")
        self.assertTrue(installs_mutter_devel(dependencies))

    def test_benchmarks_build_feature_gated_targets_in_simulation(self):
        manifest = tomllib.loads((ROOT / "Cargo.toml").read_text())
        targets = {bench["name"]: bench for bench in manifest["bench"]}
        for target in ("projection", "text_safety", "archive"):
            self.assertEqual(targets[target]["required-features"], ["benchmarks"])
        for target in ("projection", "media_thumbnail", "text_safety", "archive"):
            self.assertTrue((ROOT / f"benches/{target}.rs").is_file())
        workflow = yaml.safe_load((ROOT / ".github/workflows/benchmarks.yml").read_text())
        build_steps = workflow["jobs"]["build"]["steps"]
        build = next(step for step in build_steps if step.get("name") == "Build benchmarks")
        command, *checks = build["run"].splitlines()
        args = shlex.split(command)
        for target in targets:
            self.assertIn(f"test -x target/codspeed/analysis/zaptide/{target}", checks)
        self.assertIn("--locked", args)
        self.assertEqual(args[args.index("--features") + 1], "benchmarks")
        self.assertEqual(args[args.index("--measurement-mode") + 1], "simulation")
        self.assertEqual({args[i + 1] for i, arg in enumerate(args) if arg == "--bench"}, set(targets))
        steps = workflow["jobs"]["codspeed"]["steps"]
        action = next(step for step in steps if step.get("uses", "").startswith("CodSpeedHQ/action@"))
        self.assertEqual(action["with"]["mode"], "simulation")
        args = shlex.split(action["with"]["run"])
        self.assertEqual(args[args.index("--measurement-mode") + 1], "simulation")
        self.assertEqual({args[i + 1] for i, arg in enumerate(args) if arg == "--bench"}, set(targets))
        self.assertRegex(action["with"]["runner-version"], r"^\d+\.\d+\.\d+$")
        self.assertNotIn("token", action["with"])

    def test_benchmark_pushes_finish_and_manual_runs_are_independent(self):
        workflow = yaml.safe_load((ROOT / ".github/workflows/benchmarks.yml").read_text())
        concurrency = workflow["concurrency"]
        self.assertEqual(concurrency["cancel-in-progress"], "${{ github.event_name == 'pull_request' }}")
        self.assertIn("github.event_name == 'workflow_dispatch' && github.run_id", concurrency["group"])

    def test_benchmarks_transfer_only_same_repo_suites_to_native_runner(self):
        workflow = yaml.safe_load((ROOT / ".github/workflows/benchmarks.yml").read_text())
        runner = workflow["jobs"]["codspeed"]
        self.assertEqual(runner["needs"], "build")
        self.assertNotIn("container", runner)
        steps = workflow["jobs"]["build"]["steps"]
        checkout = next(i for i, step in enumerate(steps)
                        if step.get("uses", "").startswith("actions/checkout@"))
        self.assertTrue(any("git" in shlex.split(step.get("run", "")) for step in steps[:checkout]))
        upload = next(s for s in steps if s.get("uses", "").startswith("actions/upload-artifact@"))
        download = next(s for s in runner["steps"] if s.get("uses", "").startswith("actions/download-artifact@"))
        self.assertEqual(upload["if"], runner["if"])
        self.assertEqual(upload["with"]["name"], download["with"]["name"])
        self.assertNotIn("run-id", download["with"])
        manifest = tomllib.loads((ROOT / "Cargo.toml").read_text())
        directory = "target/codspeed/analysis/zaptide"
        self.assertEqual(download["with"]["path"], directory)
        self.assertEqual(
            set(upload["with"]["path"].splitlines()),
            {f"{directory}/{bench['name']}" for bench in manifest["bench"]},
        )

    def test_benchmark_build_has_no_oidc_and_fork_prs_skip_codspeed(self):
        workflow = yaml.safe_load((ROOT / ".github/workflows/benchmarks.yml").read_text())
        jobs = workflow["jobs"]
        self.assertEqual(
            jobs["codspeed"]["if"],
            "github.event_name != 'pull_request' || github.event.pull_request.head.repo.full_name == github.repository",
        )
        self.assertEqual(jobs["codspeed"]["permissions"], {"contents": "read", "id-token": "write"})
        self.assertNotIn("secrets.", json.dumps(jobs["codspeed"]))
        build = jobs["build"]
        self.assertEqual(build["permissions"], {"contents": "read"})
        self.assertNotIn("secrets.", json.dumps(build))

    def test_nightly_publish_is_serialized_and_only_publish_writes_contents(self):
        workflow = yaml.safe_load((ROOT / ".github/workflows/nightly.yml").read_text())
        self.assertEqual(workflow["permissions"], {"contents": "read"})
        for name, job in workflow["jobs"].items():
            if name == "publish":
                self.assertEqual(job["permissions"], {"contents": "write"})
                self.assertEqual(job["concurrency"], {"group": "nightly-publish", "cancel-in-progress": False})
            else:
                self.assertNotIn("permissions", job, name)

    def test_actions_are_immutable_and_checkouts_do_not_keep_credentials(self):
        for path in (ROOT / ".github/workflows").glob("*.yml"):
            workflow = yaml.safe_load(path.read_text())
            events = workflow.get("on", workflow.get(True))
            self.assertNotIn("pull_request_target", events, path)
            for job in workflow["jobs"].values():
                for step in job.get("steps", []):
                    action = step.get("uses")
                    if not action:
                        continue
                    self.assertRegex(action, r"@[0-9a-f]{40}$", path)
                    if action.startswith("actions/checkout@"):
                        self.assertIs(step.get("with", {}).get("persist-credentials"), False)

    def test_pull_request_workflows_cannot_write_repository_contents(self):
        for path in (ROOT / ".github/workflows").iterdir():
            if path.suffix not in {".yml", ".yaml"}:
                continue
            workflow = yaml.safe_load(path.read_text())
            events = workflow.get("on", workflow.get(True))
            if "pull_request" not in events:
                continue
            self.assertIn("permissions", workflow, path)
            for job in workflow["jobs"].values():
                permissions = job.get("permissions", workflow["permissions"])
                self.assertNotEqual(permissions, "write-all", path)
                if isinstance(permissions, dict):
                    self.assertNotEqual(permissions.get("contents"), "write", path)

    def test_dependency_check_runs_weekly_and_allows_only_known_git_sources(self):
        workflow = yaml.safe_load((ROOT / ".github/workflows/deny.yml").read_text())
        events = workflow.get("on", workflow.get(True))
        self.assertTrue(events["schedule"])
        for event in ("pull_request", "push"):
            self.assertTrue({"Cargo.lock", "Cargo.toml", "deny.toml"} <= set(events[event]["paths"]))
        self.assertEqual(events["push"]["branches"], ["main"])
        self.assertEqual(workflow["permissions"], {"contents": "read"})
        step = next(s for s in workflow["jobs"]["cargo-deny"]["steps"]
                    if s.get("uses", "").startswith("EmbarkStudios/cargo-deny-action@"))
        checks = step["with"]["command-arguments"].split()
        self.assertTrue({"advisories", "bans", "sources"} <= set(checks))
        self.assertIn("--warn unmaintained", step["with"]["command-arguments"])
        self.assertNotIn("licenses", checks)
        deny = tomllib.loads((ROOT / "deny.toml").read_text())
        self.assertEqual(deny["advisories"].get("unmaintained"), "all")
        lock = tomllib.loads((ROOT / "Cargo.lock").read_text())
        git = {re.split(r"[?#]", package["source"][len("git+"):])[0]
               for package in lock["package"]
               if package.get("source", "").startswith("git+")}
        self.assertEqual(set(deny["sources"]["allow-git"]), git)
        self.assertEqual(deny["sources"]["unknown-git"], "deny")
    def test_workflow_containers_are_pinned_by_digest(self):
        images = []
        for path in (ROOT / ".github/workflows").glob("*.yml"):
            workflow = yaml.safe_load(path.read_text())
            for job in workflow["jobs"].values():
                containers = [job.get("container")]
                containers += list(job.get("services", {}).values())
                for container in filter(None, containers):
                    image = container["image"] if isinstance(container, dict) else container
                    expression = re.fullmatch(r"\$\{\{\s*matrix\.(\w+)\s*\}\}", image)
                    if expression:
                        matrix = job["strategy"]["matrix"]
                        values = [entry[expression[1]] for entry in matrix.get("include", [])]
                        values += matrix.get(expression[1], [])
                        self.assertTrue(values, (path, image))
                        images += [(path, value) for value in values]
                    else:
                        images.append((path, image))
        self.assertTrue(images)
        for path, image in images:
            self.assertRegex(image, r"^[^@\s$]+@sha256:[0-9a-f]{64}$", path)

    def test_fetched_scripts_are_pinned_to_commits(self):
        paths = list((ROOT / ".github/workflows").glob("*.yml")) + list((ROOT / "packaging").rglob("*.sh"))
        for path in paths:
            text = path.read_text()
            self.assertNotIn("refs/heads/", text, path)
            self.assertNotIn("/releases/latest/", text, path)
            self.assertNotIn("/latest/download/", text, path)
            for ref in re.findall(r"raw\.githubusercontent\.com/[^/\s]+/[^/\s]+/([^/\s]+)/", text):
                self.assertRegex(ref, r"^[0-9a-f]{40}$", path)
        build = (ROOT / "packaging/appimage/build.sh").read_text()
        self.assertRegex(build, r"QUICK_SHARUN_SHA256=[0-9a-f]{64}\n")
        check = build.index("sha256sum -c")
        self.assertLess(build.index('wget "$QUICK_SHARUN_URL"'), check)
        self.assertLess(check, build.index("chmod +x ./quick-sharun"))
        self.assertLess(check, build.index("./quick-sharun /usr/bin/zaptide"))
        self.assertNotIn("self-updater", build)

    def test_pip_installs_exact_versions(self):
        installs = 0
        for path in (ROOT / ".github/workflows").glob("*.yml"):
            for command in re.findall(r"\bpip\"?\s+install\s+([^\n]+)", path.read_text()):
                for argument in command.split():
                    if not argument.startswith("-"):
                        installs += 1
                        self.assertIn("==", argument, path)
        self.assertTrue(installs)

    def test_tag_builds_restore_no_caches(self):
        release_only = {"release.yml", "release-appimage.yml"}
        for path in (ROOT / ".github/workflows").glob("*.yml"):
            workflow = yaml.safe_load(path.read_text())
            for job in workflow["jobs"].values():
                for step in job.get("steps", []):
                    action = step.get("uses", "")
                    if not action.startswith(("Swatinem/rust-cache@", "actions/cache@")):
                        continue
                    self.assertNotIn(path.name, release_only, action)
                    self.assertIn("!startsWith(github.ref, 'refs/tags/')", step.get("if", ""), path)

    def test_only_main_saves_build_caches(self):
        caches = 0
        for path in (ROOT / ".github/workflows").glob("*.yml"):
            workflow = yaml.safe_load(path.read_text())
            for job in workflow["jobs"].values():
                for step in job.get("steps", []):
                    if step.get("uses", "").startswith("Swatinem/rust-cache@"):
                        caches += 1
                        self.assertEqual(step.get("with", {}).get("save-if"),
                                         "${{ github.ref_name == 'main' }}", path)
        self.assertTrue(caches)

    def test_workflows_do_not_reference_the_giphy_secret(self):
        for path in (ROOT / ".github/workflows").glob("*.yml"):
            self.assertNotIn("GIPHY", path.read_text().upper(), path)

    def test_required_checks_run_on_every_pull_request(self):
        ruleset = json.loads((ROOT / ".github/main-ruleset.json").read_text())
        ci = yaml.safe_load((ROOT / ".github/workflows/ci.yml").read_text())
        events = ci.get("on", ci.get(True))
        self.assertIn("pull_request", events)
        self.assertFalse(events["pull_request"])
        self.assertEqual(ci["permissions"], {"contents": "read"})
        rule = next(r for r in ruleset["rules"] if r["type"] == "required_status_checks")
        for check in rule["parameters"]["required_status_checks"]:
            self.assertIn(check["context"], ci["jobs"])
            self.assertNotIn("if", ci["jobs"][check["context"]])
            self.assertEqual(check["integration_id"], 15368)

    def test_main_has_no_bypass_or_direct_update_exception(self):
        ruleset = json.loads((ROOT / ".github/main-ruleset.json").read_text())
        self.assertEqual(ruleset["enforcement"], "active")
        self.assertEqual(ruleset["bypass_actors"], [])
        self.assertEqual(ruleset["conditions"]["ref_name"]["include"], ["refs/heads/main"])
        rules = {rule["type"]: rule.get("parameters", {}) for rule in ruleset["rules"]}
        self.assertTrue({"pull_request", "deletion", "non_fast_forward"} <= rules.keys())
        self.assertNotIn("update", rules)
        self.assertEqual(rules["pull_request"]["required_approving_review_count"], 0)
        self.assertTrue(rules["pull_request"]["required_review_thread_resolution"])

    def test_issue_forms_have_unique_fields_and_required_information(self):
        for path in (ROOT / ".github/ISSUE_TEMPLATE").glob("*.yml"):
            if path.name == "config.yml":
                continue
            form = yaml.safe_load(path.read_text())
            self.assertTrue(form["name"] and form["description"])
            ids = [field["id"] for field in form["body"] if "id" in field]
            self.assertEqual(len(ids), len(set(ids)), path)
            for field in form["body"]:
                self.assertIn(field["type"], {"markdown", "input", "textarea", "dropdown", "checkboxes"})
                self.assertIn("attributes", field)
            self.assertTrue(any(field.get("validations", {}).get("required") for field in form["body"]))

    def test_relative_contributor_links_exist(self):
        for name in (
            "CONTRIBUTING.md",
            "MAINTAINERS.md",
            "SECURITY.md",
            "CODE_OF_CONDUCT.md",
            ".github/MAINTAINERS.md",
        ):
            path = ROOT / name
            for target in re.findall(r"\]\(([^)]+)\)", path.read_text()):
                if "://" not in target and not target.startswith("#"):
                    self.assertTrue((path.parent / target.split("#")[0]).exists(), (name, target))

    def test_data_translations_and_assets_are_consistent(self):
        po_dir = ROOT / "data/po"
        potfiles = [
            line.strip()
            for line in (po_dir / "POTFILES.in").read_text().splitlines()
            if line.strip() and not line.lstrip().startswith("#")
        ]
        self.assertTrue(potfiles)
        for rel in potfiles:
            self.assertTrue((ROOT / rel).is_file(), f"missing POTFILES.in entry: {rel}")
        linguas = [
            line.strip()
            for line in (po_dir / "LINGUAS").read_text().splitlines()
            if line.strip() and not line.lstrip().startswith("#")
        ]
        self.assertTrue(linguas)
        for lang in linguas:
            self.assertTrue((po_dir / f"{lang}.po").is_file(), f"missing catalogue: data/po/{lang}.po")
        self.assertTrue((ROOT / "data/assets/sounds/message-notification.wav").is_file())
        self.assertTrue(list((ROOT / "data/assets/themes").glob("*.json")))


if __name__ == "__main__":
    unittest.main()
