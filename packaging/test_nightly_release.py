import importlib.util
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch


SCRIPT = Path(__file__).with_name("nightly_release.py")
spec = importlib.util.spec_from_file_location("nightly_release", SCRIPT)
nightly = importlib.util.module_from_spec(spec)
spec.loader.exec_module(nightly)

REVISION = "a" * 40
OLDER = "b" * 40
TAG = "v1.0.0-20261212.101001"


class NightlyReleaseTests(unittest.TestCase):
    def test_prepare_requires_matching_run_checkout_and_current_main(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            self.files(root)
            for path in list(root.iterdir()):
                kind = {".gz": "linux", ".AppImage": "appimage", ".flatpak": "flatpak"}[path.suffix]
                arch = next(arch for arch in nightly.ARCHITECTURES if arch in path.name)
                folder = root / f"nightly-{kind}-{arch}-{TAG}"
                folder.mkdir()
                path.rename(folder / path.name)
            args = ("example/project", TAG, REVISION, root, "101", "1")
            image = next(root.glob("*/*.AppImage"))
            for extra in (image.with_suffix(".AppImage.zsync"), root / "unexpected", image.parent / "other"):
                extra.touch()
                with self.subTest(extra=extra), self.assertRaisesRegex(ValueError, "unexpected"):
                    nightly.assets_for(TAG, root, grouped=True)
                extra.unlink()
            with tempfile.TemporaryDirectory() as outside:
                moved = image.parent.rename(Path(outside) / "appimage")
                image.parent.symlink_to(moved, target_is_directory=True)
                with self.assertRaisesRegex(ValueError, "directory link"):
                    nightly.assets_for(TAG, root, grouped=True)
                image.parent.unlink()
                moved.rename(image.parent)
            (root / "extra").mkdir()
            with self.assertRaisesRegex(ValueError, "unexpected"):
                nightly.assets_for(TAG, root, grouped=True)
            (root / "extra").rmdir()
            with self.assertRaisesRegex(ValueError, "different run"):
                nightly.prepare(*args[:-1], "2")
            with patch.object(nightly, "run", return_value=OLDER), self.assertRaisesRegex(
                ValueError, "checkout"
            ):
                nightly.prepare(*args)
            with patch.object(nightly, "run", side_effect=[REVISION, OLDER]), self.assertRaisesRegex(
                ValueError, "main"
            ):
                nightly.prepare(*args)
            self.assertFalse((root / "checksums.txt").exists())
            with patch.object(nightly, "run", side_effect=[REVISION, REVISION, "[[]]"]), \
                 patch.object(nightly, "api", return_value={
                     "tag_name": "v1.0.0", "draft": False, "prerelease": False,
                 }), \
                 patch.object(nightly, "commit_for_tag", return_value=OLDER), \
                 patch.object(nightly, "is_ancestor", return_value=True):
                nightly.prepare(*args)
            metadata = json.loads((root / "build.json").read_text())
            self.assertEqual(metadata["commit"], REVISION)
            self.assertEqual(metadata["base"], "v1.0.0")
            self.assertEqual(metadata["base_commit"], OLDER)
            self.assertEqual(metadata["checksums_sha256"], nightly.digest(root / "checksums.txt"))
            self.assertEqual(len((root / "checksums.txt").read_text().splitlines()), 6)

    def test_pending_or_ambiguous_nightly_blocks_retry(self):
        marker = f"<!-- zaptide-nightly-commit: {OLDER} -->"
        for draft, body in ((True, marker), (False, ""), (False, marker * 2)):
            with self.subTest(draft=draft, body=body), self.assertRaisesRegex(ValueError, "reconciliation"):
                nightly.checked_base([{"tag_name": TAG, "draft": draft,
                                       "prerelease": True, "body": body}], None, REVISION)

    def files(self, directory):
        for arch in nightly.ARCHITECTURES:
            for suffix in ("-linux-gnu.tar.gz", ".flatpak", ".AppImage"):
                (directory / f"zaptide-{TAG}-{arch}{suffix}").write_bytes(
                    f"{arch}{suffix}".encode()
                )

    def test_assets_include_checksums_for_both_architectures(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            self.files(directory)
            assets = nightly.assets_for(TAG, directory)
            self.assertEqual(len(assets), 7)
            lines = assets[-1].read_text().splitlines()
            self.assertEqual(len(lines), 6)
            for asset in assets[:-1]:
                self.assertIn(f"{nightly.digest(asset)}  {asset.name}", lines)

    def test_missing_or_symlinked_assets_fail(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            self.files(directory)
            missing = directory / f"zaptide-{TAG}-aarch64.AppImage"
            missing.unlink()
            with self.assertRaises(ValueError):
                nightly.assets_for(TAG, directory)
            missing.symlink_to(directory / f"zaptide-{TAG}-x86_64.AppImage")
            with self.assertRaises(ValueError):
                nightly.assets_for(TAG, directory)

    def test_existing_checksum_file_is_not_overwritten(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            self.files(directory)
            checksums = directory / "checksums.txt"
            checksums.write_text("preserve")
            with self.assertRaises(FileExistsError):
                nightly.assets_for(TAG, directory)
            self.assertEqual(checksums.read_text(), "preserve")

    def test_first_nightly_uses_stable_latest(self):
        stable = {"id": 1, "tag_name": "v1.0.0", "draft": False, "prerelease": False}
        with patch.object(nightly, "commit_for_tag", return_value=OLDER), \
             patch.object(nightly, "is_ancestor", return_value=True):
            self.assertEqual(nightly.checked_base([], stable, REVISION), ("v1.0.0", None))

    def test_missing_or_non_ancestor_base_fails(self):
        with self.assertRaises(ValueError):
            nightly.checked_base([], None, REVISION)
        stable = {"tag_name": "v1.0.0", "draft": False, "prerelease": False}
        with patch.object(nightly, "commit_for_tag", return_value=OLDER), \
             patch.object(nightly, "is_ancestor", return_value=False):
            with self.assertRaises(ValueError):
                nightly.checked_base([], stable, REVISION)

    def test_previous_nightly_must_match_its_tag(self):
        previous = {
            "id": 2, "tag_name": TAG, "draft": False, "prerelease": True,
            "body": f"<!-- zaptide-nightly-commit: {OLDER} -->",
        }
        stable = {"tag_name": "v1.0.0", "draft": False, "prerelease": False}
        with patch.object(nightly, "commit_for_tag", return_value=REVISION), \
             patch.object(nightly, "is_ancestor", return_value=True):
            with self.assertRaisesRegex(ValueError, "recorded commit differ"):
                nightly.checked_base([previous], stable, REVISION)

    def test_release_notes_include_comparison_commits_and_contributors(self):
        generated = {
            "body": "## New\n\n* Feature by @fake by @alice in https://github.com/example/project/pull/1"
        }
        with patch.object(nightly, "api", return_value=generated) as api, \
             patch.object(nightly, "run", return_value="123abcd Intermediate commit\n") as run:
            notes = nightly.release_notes("example/project", TAG, REVISION, "v1.0.0")
        self.assertEqual(api.call_args.args[2]["previous_tag_name"], "v1.0.0")
        self.assertEqual(api.call_args.args[2]["target_commitish"], REVISION)
        run.assert_called_once_with("git", "log", "--format=%h %s", f"refs/tags/v1.0.0..{REVISION}")
        self.assertNotIn("@fake", notes.split("## Thanks")[1])
        self.assertIn(f"Built from commit `{REVISION}`.", notes)
        self.assertIn("## Commits\n\n- 123abcd Intermediate commit", notes)
        self.assertIn("## Thanks\n\n@alice", notes)

    def test_previous_nightly_cannot_substitute_for_stable_latest(self):
        previous = {
            "id": 2, "tag_name": TAG, "draft": False, "prerelease": True,
            "body": f"<!-- zaptide-nightly-commit: {OLDER} -->",
        }
        stable = {"id": 1, "tag_name": "v1.0.0", "draft": False, "prerelease": False}
        with patch.object(nightly, "commit_for_tag", return_value=OLDER), \
             patch.object(nightly, "is_ancestor", return_value=True):
            for latest in (None, stable | {"draft": True}, stable | {"prerelease": True}):
                with self.subTest(latest=latest), self.assertRaisesRegex(ValueError, "stable Latest"):
                    nightly.checked_base([previous], latest, REVISION)
            for tag in (TAG, "v1.0.0-rc1"):
                with self.subTest(tag=tag), self.assertRaisesRegex(ValueError, "comparison tag"):
                    nightly.checked_base([previous], stable | {"tag_name": tag}, REVISION)

    def test_real_git_history_includes_intermediate_commits(self):
        with tempfile.TemporaryDirectory() as temp:
            env = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}
            env.update(HOME=temp, GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)

            def git(*args):
                return subprocess.check_output(
                    ["git", "-C", temp, "-c", "user.name=Fixture",
                     "-c", "user.email=fixture@example.invalid",
                     "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null", *args],
                    text=True, stderr=subprocess.DEVNULL, env=env,
                ).strip()

            git("init", "-q")
            git("commit", "--allow-empty", "-qm", "stable")
            git("tag", "v1.0.0")
            git("commit", "--allow-empty", "-qm", "intermediate")
            git("commit", "--allow-empty", "-qm", "candidate")
            revision = git("rev-parse", "HEAD")
            with patch.object(nightly, "api", return_value={"body": "## New"}), \
                 patch.object(nightly, "run", side_effect=lambda *args: git(*args[1:])):
                notes = nightly.release_notes("example/project", TAG, revision, "v1.0.0")
            self.assertIn(" intermediate", notes)
            self.assertIn(" candidate", notes)
            commits = notes.split("## Commits\n\n", 1)[1].split("\n\n", 1)[0]
            self.assertEqual(len(commits.splitlines()), 2)

            previous = {
                "id": 2, "tag_name": TAG, "draft": False, "prerelease": True,
                "body": f"<!-- zaptide-nightly-commit: {revision} -->",
            }
            git("tag", TAG, revision)
            git("commit", "--allow-empty", "-qm", "next")
            newer = git("rev-parse", "HEAD")
            original_run = subprocess.run

            def isolated_run(*args, **kwargs):
                kwargs.setdefault("cwd", temp)
                kwargs.setdefault("env", env)
                return original_run(*args, **kwargs)

            stable = {"tag_name": "v1.0.0", "draft": False, "prerelease": False}
            with patch.object(nightly, "run", side_effect=lambda *args: git(*args[1:])), \
                 patch.object(subprocess, "run", side_effect=isolated_run):
                base, cleanup = nightly.checked_base([previous], stable, newer)
                self.assertEqual((base, cleanup), ("v1.0.0", previous))
                with patch.object(nightly, "api", return_value={"body": "## New"}) as api:
                    notes = nightly.release_notes("example/project", "v1.0.0-20261213.102001", newer, base)
                self.assertEqual(api.call_args.args[2]["previous_tag_name"], "v1.0.0")
                self.assertIn(" intermediate", notes)
                self.assertIn(" candidate", notes)
                self.assertIn(" next", notes)
                with self.assertRaisesRegex(ValueError, "not an ancestor"):
                    nightly.checked_base([previous], stable, git("rev-parse", "v1.0.0"))
                git("tag", "v1.1.0", newer)
                with self.assertRaisesRegex(ValueError, "not an ancestor"):
                    nightly.checked_base([previous], stable | {"tag_name": "v1.1.0"}, revision)

    def test_multiple_published_nightlies_require_reconciliation(self):
        previous = {
            "tag_name": TAG, "draft": False, "prerelease": True,
            "body": f"<!-- zaptide-nightly-commit: {OLDER} -->",
        }
        with self.assertRaises(ValueError):
            nightly.checked_base([previous, previous], None, REVISION)

    def test_previous_release_must_be_unchanged_before_deletion(self):
        previous = {
            "id": 2, "tag_name": "v1.0.0-20261211.100001",
            "draft": False, "prerelease": True,
            "body": f"<!-- zaptide-nightly-commit: {OLDER} -->",
        }
        nightly.verify_previous(previous, previous.copy())
        for field, changed in (("id", 4), ("tag_name", TAG), ("draft", True),
                               ("prerelease", False), ("body", "changed")):
            with self.subTest(field=field), self.assertRaises(ValueError):
                nightly.verify_previous(previous, previous | {field: changed})

    def test_asset_verification_rejects_partial_and_wrong_digest(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            self.files(directory)
            files = nightly.assets_for(TAG, directory)
            release = {"assets": [
                {"name": path.name, "state": "uploaded", "size": path.stat().st_size,
                 "digest": f"sha256:{nightly.digest(path)}"}
                for path in files
            ]}
            nightly.verify_assets(release, files)
            release["assets"][0]["digest"] = "sha256:" + "0" * 64
            with self.assertRaises(ValueError):
                nightly.verify_assets(release, files)
            release["assets"][0]["digest"] = f"sha256:{nightly.digest(files[0])}"
            release["assets"][0]["state"] = "open"
            with self.assertRaises(ValueError):
                nightly.verify_assets(release, files)
            release["assets"][0]["state"] = "uploaded"
            release["assets"][0]["size"] += 1
            with self.assertRaises(ValueError):
                nightly.verify_assets(release, files)
            release["assets"][0]["size"] -= 1
            release["assets"].pop()
            with self.assertRaises(ValueError):
                nightly.verify_assets(release, files)

    def test_incomplete_upload_cleans_up_verified_draft_without_deleting_previous(self):
        stable = {"id": 1, "tag_name": "v1.0.0", "draft": False, "prerelease": False}
        previous = {
            "id": 2, "tag_name": "v1.0.0-20261211.100001",
            "draft": False, "prerelease": True,
            "body": f"<!-- zaptide-nightly-commit: {OLDER} -->",
        }
        notes = f"<!-- zaptide-nightly-commit: {REVISION} -->"
        empty_draft = {"id": 3, "tag_name": TAG, "target_commitish": REVISION,
                       "draft": True, "prerelease": True, "body": notes, "assets": []}
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            self.files(directory)

            def command(*args, **kwargs):
                if args[:3] == ("git", "rev-parse", "HEAD"):
                    return REVISION
                if args[:2] == ("gh", "api"):
                    if "--method" in args and "POST" in args:
                        return "{}"
                    return REVISION if "--jq" in args else "[[]]"
                raise AssertionError(args)

            with patch.object(nightly, "run", side_effect=command), \
                 patch.object(nightly, "checked_base", return_value=(stable["tag_name"], previous)), \
                 patch.object(nightly, "release_notes", return_value=notes), \
                 patch.object(nightly, "api", side_effect=[
                     [], stable, {"id": 3}, empty_draft, empty_draft, None,
                 ]) as api:
                with self.assertRaises(ValueError):
                    nightly.publish("example/zaptide", TAG, REVISION, directory)
                self.assertEqual(
                    [entry.args[:2] for entry in api.call_args_list],
                    [
                        ("GET", f"repos/example/zaptide/git/matching-refs/tags/{TAG}"),
                        ("GET", "repos/example/zaptide/releases/latest"),
                        ("POST", "repos/example/zaptide/releases"),
                        ("GET", "repos/example/zaptide/releases/3"),
                        ("GET", "repos/example/zaptide/releases/3"),
                        ("DELETE", "repos/example/zaptide/releases/3"),
                    ],
                )

    def test_candidate_with_changed_identity_is_not_promoted_or_deleted(self):
        stable = {"id": 1, "tag_name": "v1.0.0", "draft": False, "prerelease": False}
        previous = {
            "id": 2, "tag_name": "v1.0.0-20261211.100001", "draft": False,
            "prerelease": True, "body": f"<!-- zaptide-nightly-commit: {OLDER} -->",
        }
        notes = f"<!-- zaptide-nightly-commit: {REVISION} -->"
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            self.files(directory)

            def command(*args, **kwargs):
                if args[:3] == ("git", "rev-parse", "HEAD"):
                    return REVISION
                if args[:2] == ("gh", "api"):
                    if "--method" in args and "POST" in args:
                        return "{}"
                    return REVISION if "--jq" in args else "[[]]"
                raise AssertionError(args)

            draft = {"id": 3, "tag_name": TAG, "target_commitish": REVISION,
                     "body": notes, "draft": True, "prerelease": True}
            for field, value in (("id", 4), ("tag_name", "unexpected"), ("body", "")):
                mutated = draft | {field: value}
                with self.subTest(field=field), \
                     patch.object(nightly, "run", side_effect=command), \
                     patch.object(nightly, "assets_for", return_value=[]), \
                     patch.object(nightly, "checked_base", return_value=(stable["tag_name"], previous)), \
                     patch.object(nightly, "release_notes", return_value=notes), \
                     patch.object(nightly, "verify_assets"), \
                     patch.object(nightly, "api", side_effect=[
                         [], stable, {"id": 3}, mutated, mutated,
                     ]) as api:
                    with self.assertRaisesRegex(ValueError, "identity changed"):
                        nightly.publish("example/zaptide", TAG, REVISION, directory)
                    self.assertTrue(all(entry.args[0] not in ("PATCH", "DELETE")
                                        for entry in api.call_args_list))

    def test_pre_promotion_guards_clean_up_draft_and_never_promote(self):
        stable = {"id": 1, "tag_name": "v1.0.0", "draft": False, "prerelease": False}
        other_stable = stable | {"id": 99, "tag_name": "v1.1.0"}
        previous = {
            "id": 2, "tag_name": "v1.0.0-20261211.100001", "draft": False,
            "prerelease": True, "body": f"<!-- zaptide-nightly-commit: {OLDER} -->",
        }
        notes = f"<!-- zaptide-nightly-commit: {REVISION} -->"
        draft = {"id": 3, "tag_name": TAG, "target_commitish": REVISION,
                 "body": notes, "draft": True, "prerelease": True}

        def make_command(main_shas):
            shas = iter(main_shas)
            def command(*args, **kwargs):
                if args[:3] == ("git", "rev-parse", "HEAD"):
                    return REVISION
                if args[:2] == ("gh", "api"):
                    if "--jq" in args:
                        return next(shas)
                    return "[[]]"
                raise AssertionError(args)
            return command

        cases = (
            ("wrong target_commitish", draft | {"target_commitish": OLDER}, stable, [REVISION], True),
            ("not draft", draft | {"draft": False}, stable, [REVISION], False),
            ("not prerelease", draft | {"prerelease": False}, stable, [REVISION], True),
            ("latest changed", draft, other_stable, [REVISION], True),
            ("main moved", draft, stable, [REVISION, OLDER], True),
        )
        for label, observed_draft, latest_after, main_shas, expects_delete in cases:
            responses = [[], stable, {"id": 3}, observed_draft]
            if observed_draft.get("draft") and observed_draft.get("prerelease") and observed_draft.get("target_commitish") == REVISION:
                responses.append(latest_after)
            responses.append(observed_draft)
            if expects_delete:
                responses.append(None)
            with self.subTest(case=label), \
                 patch.object(nightly, "run", side_effect=make_command(main_shas)), \
                 patch.object(nightly, "assets_for", return_value=[]), \
                 patch.object(nightly, "checked_base", return_value=(stable["tag_name"], previous)), \
                 patch.object(nightly, "release_notes", return_value=notes), \
                 patch.object(nightly, "verify_assets"), \
                 patch.object(nightly, "api", side_effect=responses) as api:
                with self.assertRaises(ValueError):
                    nightly.publish("example/zaptide", TAG, REVISION, Path("/synthetic"))
                methods = [entry.args[0] for entry in api.call_args_list]
                self.assertNotIn("PATCH", methods)
                deletes = [entry.args[1] for entry in api.call_args_list if entry.args[0] == "DELETE"]
                self.assertEqual(deletes, ["repos/example/zaptide/releases/3"] if expects_delete else [])

    def test_invalid_promoted_candidate_does_not_delete_previous_release(self):
        stable = {"id": 1, "tag_name": "v1.0.0", "draft": False, "prerelease": False}
        previous = {
            "id": 2, "tag_name": "v1.0.0-20261211.100001", "draft": False,
            "prerelease": True, "body": f"<!-- zaptide-nightly-commit: {OLDER} -->",
        }
        notes = f"<!-- zaptide-nightly-commit: {REVISION} -->"
        draft = {"id": 3, "tag_name": TAG, "target_commitish": REVISION,
                 "body": notes, "draft": True, "prerelease": True}
        promoted = draft | {"draft": False}

        def command(*args, **kwargs):
            if args[:3] == ("git", "rev-parse", "HEAD"):
                return REVISION
            if args[:2] == ("gh", "api"):
                if "--method" in args and "POST" in args:
                    return "{}"
                return REVISION if "--jq" in args else "[[]]"
            raise AssertionError(args)

        for field, value in (("id", 4), ("tag_name", "unexpected"), ("body", ""),
                             ("assets", None)):
            checks = [None, ValueError("incomplete upload")] if field == "assets" else [None, None]
            changed = promoted if field == "assets" else promoted | {field: value}
            with self.subTest(field=field), \
                 patch.object(nightly, "run", side_effect=command), \
                 patch.object(nightly, "assets_for", return_value=[]), \
                 patch.object(nightly, "checked_base", return_value=(stable["tag_name"], previous)), \
                 patch.object(nightly, "release_notes", return_value=notes), \
                 patch.object(nightly, "verify_assets", side_effect=checks), \
                 patch.object(nightly, "api", side_effect=[
                     [], stable, {"id": 3}, draft, stable,
                     changed, stable,
                 ]) as api:
                with self.assertRaises(ValueError):
                    nightly.publish("example/zaptide", TAG, REVISION, Path("/synthetic"))
                self.assertNotIn("DELETE", [entry.args[0] for entry in api.call_args_list])

    def test_get_tag_ref_rejects_prefix_lists_and_wrong_ref(self):
        for payload in ([], [{"ref": f"refs/tags/{TAG}"}], {"ref": "refs/tags/other", "object": {}}):
            with self.subTest(payload=payload), \
                 patch.object(nightly, "api", return_value=payload):
                with self.assertRaisesRegex(ValueError, "unexpected tag ref"):
                    nightly.get_tag_ref("example/zaptide", TAG)

    def test_format_error_includes_command_stderr(self):
        err = subprocess.CalledProcessError(1, "gh", stderr="HTTP 422: tag protected\n")
        self.assertIn("HTTP 422: tag protected", nightly.format_error(err))
        wrapped = RuntimeError("promotion failed")
        wrapped.__cause__ = err
        self.assertIn("HTTP 422: tag protected", nightly.format_error(wrapped))

    def test_complete_candidate_replaces_only_verified_previous_release(self):
        stable = {"id": 1, "tag_name": "v1.0.0", "draft": False, "prerelease": False}
        stable_commit = "c" * 40
        previous = {
            "id": 2, "tag_name": "v1.0.0-20261211.100001", "draft": False,
            "prerelease": True, "body": f"<!-- zaptide-nightly-commit: {OLDER} -->",
        }
        notes = f"<!-- zaptide-nightly-commit: {REVISION} -->"

        def command(*args, **kwargs):
            if args[:3] == ("git", "rev-parse", "HEAD"):
                return REVISION
            if args[:2] == ("gh", "api"):
                if "--method" in args and "POST" in args:
                    return "{}"
                return REVISION if "--jq" in args else json.dumps([[previous, stable]])
            raise AssertionError(args)

        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            self.files(directory)
            files = nightly.assets_for(TAG, directory)
            assets = [
                {"name": path.name, "state": "uploaded", "size": path.stat().st_size,
                 "digest": f"sha256:{nightly.digest(path)}"}
                for path in files
            ]
            draft = {"id": 3, "tag_name": TAG, "target_commitish": REVISION,
                     "draft": True, "prerelease": True,
                     "body": notes, "assets": assets}
            promoted = draft | {"draft": False}
            reference = {"ref": f"refs/tags/{TAG}", "object": {"type": "commit", "sha": REVISION}}
            old_reference = {"ref": f"refs/tags/{previous['tag_name']}",
                             "object": {"type": "commit", "sha": OLDER}}
            for observed in (draft, promoted):
                with self.subTest(draft=observed["draft"]), \
                     patch.object(nightly, "run", side_effect=command), \
                     patch.object(nightly, "assets_for", return_value=files), \
                     patch.object(nightly, "checked_base", return_value=(stable["tag_name"], previous)), \
                     patch.object(nightly, "release_notes", return_value=notes), \
                     patch.object(nightly, "api", side_effect=[
                         [], stable, {"id": 3}, draft, stable,
                         subprocess.CalledProcessError(1, "gh", stderr="timeout"), observed,
                     ]) as api:
                    with self.assertRaisesRegex(RuntimeError, "reconcile release 3"):
                        nightly.publish("example/zaptide", TAG, REVISION, directory)
                    self.assertEqual(api.call_args.args, ("GET", "repos/example/zaptide/releases/3"))
                    self.assertNotIn("DELETE", [entry.args[0] for entry in api.call_args_list])
            with patch.object(nightly, "run", side_effect=command), \
                 patch.object(nightly, "assets_for", return_value=files), \
                 patch.object(nightly, "release_notes", return_value=notes) as release_notes, \
                 patch.object(nightly, "commit_for_tag", side_effect={
                     stable["tag_name"]: stable_commit, previous["tag_name"]: OLDER,
                 }.__getitem__), \
                 patch.object(nightly, "is_ancestor", return_value=True), \
                 patch.object(nightly, "api", side_effect=[
                     [], stable, {"id": 3}, draft, stable, promoted, stable,
                     reference, previous, old_reference, None, None,
                 ]) as api:
                nightly.publish("example/zaptide", TAG, REVISION, directory, run_id="101", attempt="1")
                release_notes.assert_called_once_with("example/zaptide", TAG, REVISION, "v1.0.0")
                metadata = json.loads((directory / "build.json").read_text())
                self.assertEqual(metadata["base"], "v1.0.0")
                self.assertEqual(metadata["base_commit"], stable_commit)
                deletes = [entry.args for entry in api.call_args_list if entry.args[0] == "DELETE"]
                self.assertEqual(deletes, [
                    ("DELETE", "repos/example/zaptide/releases/2"),
                    ("DELETE", f"repos/example/zaptide/git/refs/tags/{previous['tag_name']}"),
                ])
                self.assertEqual(api.call_args_list[-2].args[0], "DELETE")
                self.assertEqual(api.call_args_list[-3].args[1],
                                 f"repos/example/zaptide/git/ref/tags/{previous['tag_name']}")

            cases = (
                ("missing asset", promoted | {"assets": assets[:-1]}, stable, reference, previous, old_reference),
                ("latest changed after promote", promoted, stable | {"id": 99}, reference, previous, old_reference),
                ("promoted tag sha mismatch", promoted, stable, reference | {"object": {"type": "commit", "sha": OLDER}}, previous, old_reference),
                ("changed previous tag", promoted, stable, reference, previous | {"tag_name": TAG}, old_reference),
                ("changed previous state", promoted, stable, reference, previous | {"prerelease": False}, old_reference),
                ("changed previous body", promoted, stable, reference, previous | {"body": "changed"}, old_reference),
                ("previous tag sha mismatch", promoted, stable, reference, previous, old_reference | {"object": {"type": "commit", "sha": REVISION}}),
            )
            for name, candidate, latest_after, cand_ref, current_previous, prev_ref in cases:
                with self.subTest(name=name), \
                     patch.object(nightly, "run", side_effect=command), \
                     patch.object(nightly, "assets_for", return_value=files), \
                     patch.object(nightly, "checked_base", return_value=(stable["tag_name"], previous)), \
                     patch.object(nightly, "release_notes", return_value=notes), \
                     patch.object(nightly, "commit_for_tag", return_value=OLDER), \
                     patch.object(nightly, "api", side_effect=[
                         [], stable, {"id": 3}, draft, stable, candidate, latest_after,
                         cand_ref, current_previous, prev_ref, None, None,
                     ]) as api:
                    with self.assertRaises(ValueError):
                        nightly.publish("example/zaptide", TAG, REVISION, directory)
                    self.assertNotIn("DELETE", [entry.args[0] for entry in api.call_args_list])


if __name__ == "__main__":
    unittest.main()
