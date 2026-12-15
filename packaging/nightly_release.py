#!/usr/bin/env python3
"""Prepare and publish ZapTide nightly releases."""

import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import urllib.parse


VERSION = r"v(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)"
TAG = re.compile(VERSION + r"-[0-9]{8}\.[1-9][0-9]*\Z")
REVISION = re.compile(r"[0-9a-f]{40}\Z")
MARKER = re.compile(r"<!-- zaptide-nightly-commit: ([0-9a-f]{40}) -->")
ARCHITECTURES = ("x86_64", "aarch64")


def run(*args, input_text=None):
    return subprocess.run(
        args, input=input_text, text=True, stdout=subprocess.PIPE,
        stderr=subprocess.PIPE, check=True,
    ).stdout


def api(method, path, payload=None):
    command = ["gh", "api", "--method", method, path]
    if payload is not None:
        command.extend(["--input", "-"])
    output = run(*command, input_text=None if payload is None else json.dumps(payload))
    return json.loads(output) if output.strip() else None


def digest(path):
    checksum = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            checksum.update(block)
    return checksum.hexdigest()


def assets_for(tag, directory, *, grouped=False):
    files = []
    for arch in ARCHITECTURES:
        for kind, suffix in (("linux", "-linux-gnu.tar.gz"), ("flatpak", ".flatpak"),
                             ("appimage", ".AppImage")):
            folder = directory / f"nightly-{kind}-{arch}-{tag}" if grouped else directory
            if folder.is_symlink():
                raise ValueError("unexpected artifact directory link")
            files.append(folder / f"zaptide-{tag}-{arch}{suffix}")
    for path in files:
        if not path.is_file() or path.is_symlink() or path.stat().st_size == 0:
            raise ValueError(f"missing or invalid asset: {path.name}")
    if grouped and (
        set(directory.iterdir()) != {path.parent for path in files}
        or any(set(path.parent.iterdir()) != {path} for path in files)
    ):
        raise ValueError("unexpected nightly artifact or directory")
    checksums = directory / "checksums.txt"
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW
    with os.fdopen(os.open(checksums, flags, 0o600), "w", encoding="utf-8") as output:
        output.write("".join(f"{digest(path)}  {path.name}\n" for path in files))
    return files + [checksums]


def require_current_main(repo, revision):
    current = run("gh", "api", f"repos/{repo}/git/ref/heads/main", "--jq", ".object.sha")
    if current.strip() != revision:
        raise ValueError("candidate no longer matches main")


def upload_asset(repo, release_id, path):
    name = urllib.parse.quote(path.name, safe="")
    url = f"https://uploads.github.com/repos/{repo}/releases/{release_id}/assets?name={name}"
    output = run(
        "gh", "api", "--method", "POST", url,
        "-H", "Content-Type: application/octet-stream",
        "--input", str(path),
    )
    return json.loads(output) if output.strip() else None


def write_metadata(directory, repo, tag, revision, base, run_id, attempt, checksums):
    metadata = {
        "repository": repo, "commit": revision, "tag": tag, "base": base,
        "base_commit": commit_for_tag(base), "run_id": run_id, "attempt": attempt,
        "checksums_sha256": digest(checksums),
    }
    with (directory / "build.json").open("x", encoding="utf-8") as output:
        json.dump(metadata, output, indent=2)
        output.write("\n")


def validate_run_identity(tag, run_id, attempt):
    if not re.fullmatch(r"[1-9][0-9]*", run_id) or not re.fullmatch(r"[1-9][0-9]{0,2}", attempt):
        raise ValueError("invalid workflow run")
    if not tag.endswith(f".{run_id}{attempt.zfill(3)}"):
        raise ValueError("nightly tag belongs to a different run")


def get_tag_ref(repo, tag):
    payload = api("GET", f"repos/{repo}/git/ref/tags/{tag}")
    if not isinstance(payload, dict) or payload.get("ref") != f"refs/tags/{tag}":
        raise ValueError(f"unexpected tag ref response for {tag}")
    obj = payload.get("object")
    if not isinstance(obj, dict):
        raise ValueError(f"missing tag ref object for {tag}")
    return obj


def tag_exists_remotely(repo, tag):
    refs = api("GET", f"repos/{repo}/git/matching-refs/tags/{tag}")
    if not isinstance(refs, list):
        raise ValueError(f"unexpected matching-refs response for {tag}")
    return any(isinstance(item, dict) and item.get("ref") == f"refs/tags/{tag}" for item in refs)


def cleanup_draft(repo, release_id, tag, revision):
    try:
        observed = api("GET", f"repos/{repo}/releases/{release_id}")
        if not isinstance(observed, dict) or observed.get("draft") is not True:
            return
        verify_identity(observed, release_id, tag, revision)
        api("DELETE", f"repos/{repo}/releases/{release_id}")
    except ValueError:
        pass
    except subprocess.CalledProcessError as error:
        print(f"warning: failed to clean up draft release {release_id}: {format_error(error)}",
              file=sys.stderr)


def prepare(repo, tag, revision, directory, run_id, attempt):
    if not re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", repo):
        raise ValueError("invalid repository")
    if not TAG.fullmatch(tag) or not REVISION.fullmatch(revision):
        raise ValueError("invalid nightly tag or revision")
    validate_run_identity(tag, run_id, attempt)
    if run("git", "rev-parse", "HEAD").strip() != revision:
        raise ValueError("checkout does not match the requested revision")
    require_current_main(repo, revision)
    pages = json.loads(run("gh", "api", "--paginate", "--slurp", f"repos/{repo}/releases"))
    latest = api("GET", f"repos/{repo}/releases/latest")
    base, _ = checked_base([item for page in pages for item in page], latest, revision)
    checksums = assets_for(tag, directory, grouped=True)[-1]
    write_metadata(directory, repo, tag, revision, base, run_id, attempt, checksums)


def nightly_release(release):
    body = release.get("body") or ""
    return (
        release.get("prerelease") is True
        and release.get("draft") is False
        and TAG.fullmatch(release.get("tag_name") or "") is not None
        and MARKER.search(body) is not None
    )


def commit_for_tag(tag):
    return run("git", "rev-parse", "--verify", f"refs/tags/{tag}^{{commit}}").strip()


def is_ancestor(older, newer):
    result = subprocess.run(
        ["git", "merge-base", "--is-ancestor", older, newer],
        stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True,
    )
    if result.returncode not in (0, 1):
        raise RuntimeError(result.stderr.strip() or "cannot compare commits")
    return result.returncode == 0


def checked_base(releases, latest, revision):
    for release in releases:
        if TAG.fullmatch(release.get("tag_name") or "") and (
            not nightly_release(release) or len(MARKER.findall(release["body"])) != 1
        ):
            raise ValueError("unrecognized nightly or pending draft requires reconciliation")
    nightlies = [release for release in releases if nightly_release(release)]
    if len(nightlies) > 1:
        raise ValueError("multiple published nightlies require manual reconciliation")
    previous = nightlies[0] if nightlies else None
    if not latest or latest.get("draft") is not False or latest.get("prerelease") is not False:
        raise ValueError("no published stable Latest release is available")
    base_tag = latest.get("tag_name") or ""
    if not re.fullmatch(VERSION, base_tag):
        raise ValueError("invalid comparison tag")
    if not is_ancestor(commit_for_tag(base_tag), revision):
        raise ValueError("stable Latest is not an ancestor of the candidate")
    if previous:
        previous_commit = commit_for_tag(previous["tag_name"])
        if MARKER.search(previous["body"]).group(1) != previous_commit:
            raise ValueError("nightly tag and recorded commit differ")
        if not is_ancestor(previous_commit, revision):
            raise ValueError("previous nightly is not an ancestor of the candidate")
    return base_tag, previous


def release_notes(repo, tag, revision, base_tag):
    generated = api("POST", f"repos/{repo}/releases/generate-notes", {
        "tag_name": tag,
        "target_commitish": revision,
        "previous_tag_name": base_tag,
        "configuration_file_path": ".github/release.yml",
    })
    body = generated["body"].strip()
    contributors = sorted(set(re.findall(r"\bby @([A-Za-z0-9][A-Za-z0-9-]{0,38}) in https://github\.com/"
                                        + re.escape(repo) + r"/pull/[0-9]+[ \t]*$", body, re.MULTILINE)),
                          key=str.casefold)
    commits = run("git", "log", "--format=%h %s", f"refs/tags/{base_tag}..{revision}").strip()
    sections = [f"Built from commit `{revision}`.", f"<!-- zaptide-nightly-commit: {revision} -->", body]
    if commits:
        sections.append("## Commits\n\n" + "\n".join(f"- {line}" for line in commits.splitlines()))
    if contributors:
        sections.append("## Thanks\n\n" + ", ".join(f"@{name}" for name in contributors))
    sections.append(
        "This build uses the stable profile. Returning to an older version may be "
        "incompatible. Update nightly AppImages manually."
    )
    return "\n\n".join(section for section in sections if section) + "\n"


def verify_assets(release, files):
    assets = {asset["name"]: asset for asset in release.get("assets", [])}
    if len(release.get("assets", [])) != len(files) or set(assets) != {path.name for path in files}:
        raise ValueError("release asset list does not match the candidate")
    for path in files:
        asset = assets[path.name]
        if asset.get("state") != "uploaded" or asset.get("size") != path.stat().st_size:
            raise ValueError(f"release asset is incomplete: {path.name}")
        if asset.get("digest") != f"sha256:{digest(path)}":
            raise ValueError(f"release asset digest differs: {path.name}")


def verify_identity(release, release_id, tag, revision):
    if (release.get("id") != release_id or release.get("tag_name") != tag
            or MARKER.findall(release.get("body") or "") != [revision]):
        raise ValueError("candidate release identity changed")


def verify_previous(previous, current):
    fields = ("id", "tag_name", "body", "draft", "prerelease")
    if not nightly_release(current) or any(previous.get(field) != current.get(field) for field in fields):
        raise ValueError("previous release changed; previous release retained")


def publish(repo, tag, revision, directory, *, run_id=None, attempt=None, grouped=False):
    if not re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", repo):
        raise ValueError("invalid repository")
    if not TAG.fullmatch(tag) or not REVISION.fullmatch(revision):
        raise ValueError("invalid nightly tag or revision")
    if run_id is not None or attempt is not None:
        validate_run_identity(tag, run_id or "", attempt or "")
    if run("git", "rev-parse", "HEAD").strip() != revision:
        raise ValueError("checkout does not match the requested revision")
    if tag_exists_remotely(repo, tag):
        raise ValueError("candidate tag already exists")
    files = assets_for(tag, directory, grouped=grouped)
    releases = json.loads(run("gh", "api", "--paginate", "--slurp", f"repos/{repo}/releases"))
    releases = [release for page in releases for release in page]
    if any(release.get("tag_name") == tag for release in releases):
        raise ValueError("candidate release already exists; reconcile it before retrying")
    latest = api("GET", f"repos/{repo}/releases/latest")
    base_tag, previous = checked_base(releases, latest, revision)
    if run_id is not None and attempt is not None:
        write_metadata(directory, repo, tag, revision, base_tag, run_id, attempt, files[-1])
    notes = release_notes(repo, tag, revision, base_tag)
    if MARKER.findall(notes) != [revision]:
        raise ValueError("generated notes contain an unexpected nightly marker")
    require_current_main(repo, revision)
    created = api("POST", f"repos/{repo}/releases", {
        "tag_name": tag, "target_commitish": revision, "name": tag,
        "body": notes, "draft": True, "prerelease": True, "make_latest": "false",
    })
    release_id = created["id"]
    try:
        for path in files:
            upload_asset(repo, release_id, path)
        draft = api("GET", f"repos/{repo}/releases/{release_id}")
        verify_assets(draft, files)
        verify_identity(draft, release_id, tag, revision)
        if not draft.get("draft") or not draft.get("prerelease") or draft.get("target_commitish") != revision:
            raise ValueError("candidate is not a draft prerelease for the candidate commit")
        if api("GET", f"repos/{repo}/releases/latest")["id"] != latest["id"]:
            raise ValueError("stable Latest changed during preparation")
        require_current_main(repo, revision)
    except Exception:
        cleanup_draft(repo, release_id, tag, revision)
        raise
    try:
        promoted = api("PATCH", f"repos/{repo}/releases/{release_id}", {
            "draft": False, "prerelease": True, "make_latest": "false",
        })
    except subprocess.CalledProcessError as error:
        observed = api("GET", f"repos/{repo}/releases/{release_id}")
        verify_identity(observed, release_id, tag, revision)
        raise RuntimeError(
            f"promotion failed or response lost; draft={observed.get('draft')}; reconcile release {release_id}"
        ) from error
    verify_identity(promoted, release_id, tag, revision)
    verify_assets(promoted, files)
    current_latest = api("GET", f"repos/{repo}/releases/latest")
    if promoted.get("draft") or not promoted.get("prerelease") or current_latest["id"] != latest["id"]:
        raise ValueError("promotion or stable Latest verification failed; previous release retained")
    candidate_ref = get_tag_ref(repo, tag)
    if candidate_ref.get("type") != "commit" or candidate_ref.get("sha") != revision:
        raise ValueError("promoted tag does not identify the candidate commit")
    if previous:
        current_previous = api("GET", f"repos/{repo}/releases/{previous['id']}")
        verify_previous(previous, current_previous)
        previous_ref = get_tag_ref(repo, previous["tag_name"])
        if previous_ref.get("type") != "commit" or previous_ref.get("sha") != commit_for_tag(previous["tag_name"]):
            raise ValueError("previous tag changed; previous release retained")
        api("DELETE", f"repos/{repo}/releases/{previous['id']}")
        api("DELETE", f"repos/{repo}/git/refs/tags/{previous['tag_name']}")


def format_error(error):
    detail = str(error)
    source = error if isinstance(error, subprocess.CalledProcessError) else error.__cause__
    if isinstance(source, subprocess.CalledProcessError):
        stderr = (source.stderr or "").strip()
        if stderr:
            detail = f"{detail}: {stderr}"
    return detail


if __name__ == "__main__":
    mode = "prepare"
    try:
        args = sys.argv[1:]
        if len(args) == 2 and args[0] in ("prepare", "publish"):
            mode, target = args
        elif len(args) == 1:
            target = args[0]
        else:
            raise ValueError("expected [prepare|publish] <directory>")
        if mode == "publish":
            publish(os.environ["GITHUB_REPOSITORY"], os.environ["NIGHTLY_TAG"],
                    os.environ["GITHUB_SHA"], Path(target),
                    run_id=os.environ["GITHUB_RUN_ID"],
                    attempt=os.environ["GITHUB_RUN_ATTEMPT"], grouped=True)
        else:
            prepare(os.environ["GITHUB_REPOSITORY"], os.environ["NIGHTLY_TAG"],
                    os.environ["GITHUB_SHA"], Path(target),
                    os.environ["GITHUB_RUN_ID"], os.environ["GITHUB_RUN_ATTEMPT"])
    except (KeyError, IndexError, OSError, ValueError, RuntimeError, subprocess.CalledProcessError) as error:
        print(f"nightly {mode} failed: {format_error(error)}", file=sys.stderr)
        sys.exit(1)
