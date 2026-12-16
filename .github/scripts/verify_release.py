#!/usr/bin/env python3
"""Verify a newly published semguard release. Does not publish, install, or use credentials.

Supply the original npm-tested-tarballs artifact ZIP downloaded for the pinned run,
not a re-zipped copy. Its bytes must match the digest from the Actions API.
"""
import argparse
import base64
import hashlib
import io
import json
from pathlib import Path
import platform
import re
import subprocess
import sys
import tarfile
import tempfile
import urllib.parse
import zipfile

REPO = "leostera/semguard"
GITHUB = f"https://api.github.com/repos/{REPO}"
# This is the expected release matrix, not a list inferred from the assets we receive.
TARGETS = {
    "aarch64-apple-darwin": ("darwin-arm64", "@leostera/semguard-darwin-arm64", "semguard"),
    "x86_64-apple-darwin": ("darwin-x64", "@leostera/semguard-darwin-x64", "semguard"),
    "aarch64-unknown-linux-musl": ("linux-arm64", "@leostera/semguard-linux-arm64", "semguard"),
    "x86_64-unknown-linux-musl": ("linux-x64", "@leostera/semguard-linux-x64", "semguard"),
    "x86_64-pc-windows-msvc": ("win32-x64", "@leostera/semguard-win32-x64", "semguard.exe"),
}
ARCHIVE_FILES = {f"semguard-{t}.{'zip' if 'windows' in t else 'tar.gz'}" for t in TARGETS}
SIDECARS = {f"{a}.sha256" for a in ARCHIVE_FILES}
SUMS = "SHA256SUMS.txt"
PLATFORM_NPM = tuple(spec[1] for spec in TARGETS.values())
NPM = (*PLATFORM_NPM, "semguard", "opencode-semguard", "pi-semguard")
CRATES = (
    "semguard",
    "semguard-cache",
    "semguard-check",
    "semguard-fsevents",
    "semguard-graph",
    "semguard-lang",
    "semguard-lang-csharp",
    "semguard-lang-python",
    "semguard-lang-rust",
    "semguard-lang-swift",
    "semguard-lang-ts",
    "semguard-langs",
    "semguard-scip",
    "semguard-server",
)
MIB = 1024 * 1024


def require(condition, message):
    if not condition:
        raise ValueError(message)


def unscoped(pkg):
    return pkg.split("/", 1)[1] if "/" in pkg else pkg


def get(url, dest, cap=2 * MIB):
    # Fixed public endpoints only. Ignore curlrc and proxy/token environment;
    # release asset redirects are HTTPS and carry no client credentials.
    seconds = 120 if cap > 2 * MIB else 30
    result = subprocess.run([
        "/usr/bin/curl", "-q", "--fail", "--silent", "--location", "--max-redirs", "3",
        "--proto", "=https", "--proto-redir", "=https", "--connect-timeout", "8",
        "--max-time", str(seconds), "--max-filesize", str(cap),
        "--user-agent", f"semguard-release-verifier (https://github.com/{REPO})",
        "--write-out", "%{size_download} bytes in %{time_total}s", "--output", str(dest), url,
    ], env={"PATH": "/usr/bin:/bin"}, timeout=seconds + 4, capture_output=True, text=True)
    # Do not print curl's redirect URLs or response bodies on error.
    require(result.returncode == 0, f"GET failed for {url} (curl {result.returncode}, {result.stdout})")
    require(0 < dest.stat().st_size <= cap, f"unexpected response size for {url}")


def api(url, work):
    dest = work / "reply.json"
    get(url, dest)
    return json.loads(dest.read_bytes())


def sha256(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def require_tag_and_run(release_tag, sha, run_id, work):
    ref = api(f"{GITHUB}/git/ref/tags/{release_tag}", work)
    require(ref["ref"] == f"refs/tags/{release_tag}", "wrong tag ref")
    obj = ref["object"]
    if obj["type"] == "tag":
        tag = api(f"{GITHUB}/git/tags/{obj['sha']}", work)
        require(tag["sha"] == obj["sha"] and tag["tag"] == release_tag, "wrong annotated tag")
        obj = tag["object"]
    require(obj["type"] == "commit" and obj["sha"] == sha, "tag points at a different commit")
    run = api(f"{GITHUB}/actions/runs/{run_id}", work)
    require(
        run["id"] == run_id and run["head_sha"] == sha and run["event"] == "push"
        and run["head_branch"] == release_tag
        and run["path"].split("@", 1)[0] == ".github/workflows/release.yml"
        and run["status"] == "completed" and run["conclusion"] == "success",
        "run is not the successful release tag-push for the pinned commit",
    )
    print(f"GitHub tag {release_tag} → {sha}; successful release run {run_id}", flush=True)


def verify_native(release_tag, work):
    release = api(f"{GITHUB}/releases/tags/{release_tag}", work)
    require(
        release["tag_name"] == release_tag and not release["draft"] and not release["prerelease"],
        "expected published non-prerelease",
    )
    assets = {a["name"]: a for a in release["assets"]}
    expected_assets = ARCHIVE_FILES | SIDECARS | {SUMS}
    require(
        set(assets) == expected_assets and len(release["assets"]) == len(assets),
        "release asset names do not match the five-target matrix, .sha256 sidecars, and SHA256SUMS.txt",
    )
    for name, asset in sorted(assets.items()):
        dest = work / name
        url = f"https://github.com/{REPO}/releases/download/{release_tag}/{name}"
        require(
            asset["state"] == "uploaded" and asset["browser_download_url"] == url,
            f"unexpected asset metadata for {name}",
        )
        cap = 128 * MIB if name in ARCHIVE_FILES else 8192
        get(url, dest, cap)
        require(dest.stat().st_size == asset["size"], f"asset size mismatch for {name}")
        require(asset.get("digest") == "sha256:" + sha256(dest), f"missing or wrong GitHub asset digest: {name}")
    sums = {}
    for line in (work / SUMS).read_text(encoding="ascii").splitlines():
        m = re.fullmatch(r"([0-9a-f]{64}) [ *]([A-Za-z0-9_.-]+)", line)
        require(m is not None, "invalid SHA256SUMS.txt line")
        digest, name = m.groups()
        require(name not in sums, f"duplicate SHA256SUMS entry: {name}")
        sums[name] = digest
    require(set(sums) == ARCHIVE_FILES, "checksum names do not match the five-target matrix")
    for name, digest in sorted(sums.items()):
        actual = sha256(work / name)
        require(actual == digest, f"checksum mismatch: {name}")
        sidecar = (work / f"{name}.sha256").read_text(encoding="ascii").strip()
        require(sidecar.split()[0] == actual, f"sidecar checksum mismatch: {name}.sha256")
    print("Native archive SHA-256 verified: " + ", ".join(TARGETS), flush=True)


def tested_tarballs(run_id, archive, work):
    require(archive.is_file() and archive.stat().st_size <= 160 * MIB, "missing or oversized Actions ZIP")
    data = api(f"{GITHUB}/actions/runs/{run_id}/artifacts?name=npm-tested-tarballs&per_page=100", work)
    rows = data["artifacts"]
    require(data["total_count"] == len(rows) == 1, "expected exactly one tested npm artifact")
    artifact = rows[0]
    require(
        artifact["name"] == "npm-tested-tarballs" and not artifact["expired"]
        and artifact["size_in_bytes"] == archive.stat().st_size
        and artifact.get("digest") == "sha256:" + sha256(archive),
        "local ZIP does not match the pinned run's npm-tested-tarballs artifact digest/size",
    )
    print(f"Actions artifact {artifact['id']} digest verified", flush=True)
    tarballs = {}
    expected_entries = sorted(f"{unscoped(pkg)}.tgz" for pkg in NPM)
    with zipfile.ZipFile(archive) as z:
        require(sorted(z.namelist()) == expected_entries, "unexpected tested npm artifact contents")
        for pkg in NPM:
            name = f"{unscoped(pkg)}.tgz"
            require(0 < z.getinfo(name).file_size <= 128 * MIB, f"bad size for {name}")
            tarballs[pkg] = z.read(name)
    return tarballs


def verify_npm(version, tarballs, work):
    for pkg, tarball in tarballs.items():
        digest = "sha512-" + base64.b64encode(hashlib.sha512(tarball).digest()).decode("ascii")
        tarball_url = f"https://registry.npmjs.org/{pkg}/-/{unscoped(pkg)}-{version}.tgz"
        tags = api(f"https://registry.npmjs.org/-/package/{urllib.parse.quote(pkg, safe='')}/dist-tags", work)
        require(tags.get("latest") == version, f"npm latest dist-tag mismatch for {pkg}")
        doc = api(f"https://registry.npmjs.org/{pkg}/{version}", work)
        require(
            doc["name"] == pkg and doc["version"] == version
            and doc["dist"]["tarball"] == tarball_url
            and doc["dist"]["integrity"] == digest,
            f"npm metadata/integrity mismatch for {pkg}/{version}",
        )
        manifest = json.loads(tar_member(io.BytesIO(tarball), "package/package.json", 64 * 1024))
        require(manifest["name"] == pkg and manifest["version"] == version, f"wrong npm package identity: {pkg}")
        public = work / f"{unscoped(pkg)}.tgz"
        get(tarball_url, public, 128 * MIB)
        require(public.read_bytes() == tarball, f"public tarball differs from CI: {pkg}")
        print(f"npm {pkg}@{version} and latest: registry bytes match CI ({digest})", flush=True)


def tar_member(blob, name, cap=128 * MIB):
    # Stream over a trusted, checksum-verified archive; never extract by path.
    with tarfile.open(fileobj=blob, mode="r|gz") as archive:
        for member in archive:
            if member.name in (name, f"./{name}"):
                require(member.isfile() and 0 < member.size <= cap, f"invalid tar member: {name}")
                return archive.extractfile(member).read(cap + 1)
    raise ValueError(f"missing tar member: {name}")


def native_binary(target, work):
    _, _, bin_name = TARGETS[target]
    member = f"semguard-{target}/{bin_name}"
    if "windows" in target:
        with zipfile.ZipFile(work / f"semguard-{target}.zip") as archive:
            info = archive.getinfo(member)
            require(not info.is_dir() and 0 < info.file_size <= 128 * MIB, "bad Windows archive")
            return archive.read(info)
    with (work / f"semguard-{target}.tar.gz").open("rb") as archive:
        return tar_member(archive, member)


def check_architecture(binary, platform_name):
    if platform_name.startswith("darwin-"):
        header = {"darwin-arm64": "cffaedfe0c000001", "darwin-x64": "cffaedfe07000001"}[platform_name]
        matches = binary[:8].hex() == header  # Mach-O 64, little endian, then CPU type
    elif platform_name.startswith("linux-"):
        machine = {"linux-arm64": 183, "linux-x64": 62}[platform_name]
        matches = binary[:6] == bytes.fromhex("7f454c460201") and int.from_bytes(binary[18:20], "little") == machine
    else:
        pe = int.from_bytes(binary[0x3c:0x40], "little")
        matches = platform_name == "win32-x64" and binary[:2] == b"MZ" and binary[pe:pe + 6] == b"PE\x00\x00\x64\x86"
    require(matches, f"wrong executable architecture: {platform_name}")


def verified_host_binary(tarballs, work):
    host = None
    for target, (platform_name, pkg, bin_name) in TARGETS.items():
        binary = native_binary(target, work)
        check_architecture(binary, platform_name)
        npm_bin = tar_member(io.BytesIO(tarballs[pkg]), f"package/bin/{bin_name}")
        require(npm_bin == binary, f"GitHub and npm binaries differ: {platform_name}")
        if platform_name == "darwin-arm64":
            host = binary
    require(host is not None, "macOS ARM64 binary missing")
    print("All five native binaries match their npm packages and architecture", flush=True)
    return host


def smoke_native(version, native, work):
    binary = work / "semguard"
    binary.write_bytes(native)
    binary.chmod(0o700)
    proj = work / "smoke"
    proj.mkdir()
    (proj / "semguard.toml").write_text('[rules]\npacks = ["rust"]\n', encoding="utf-8")
    (proj / "lib.rs").write_text("pub fn add(a: i32, b: i32) -> i32 { a + b }\n", encoding="utf-8")
    env = {"PATH": "/usr/bin:/bin", "HOME": str(work), "SEMGUARD_HOME": str(work / "home"), "NO_COLOR": "1"}

    def run(*args):
        result = subprocess.run([str(binary), *args], cwd=proj, env=env, timeout=15,
                                capture_output=True, text=True)
        require(result.returncode == 0, f"native command {args[0]} exited {result.returncode}: {result.stderr}")
        return result.stdout.strip()

    require(run("--version") == f"semguard {version}", "wrong binary version")
    run("check", "--no-cache", "--no-server", "--root", str(proj))
    print(f"macOS ARM64 bytes identical; semguard {version}; native check passed", flush=True)


def verify_crates(version, sha, work):
    for name in CRATES:
        doc = api(f"https://crates.io/api/v1/crates/{name}/{version}", work)["version"]
        require(
            doc["crate"] == name and doc["num"] == version and doc["yanked"] is False
            and re.fullmatch(r"[0-9a-f]{64}", doc["checksum"]) is not None,
            f"crate {name}@{version} missing, yanked or invalid",
        )
        prefix = f"{name}-{version}"
        archive = work / f"{prefix}.crate"
        get(f"https://static.crates.io/crates/{name}/{prefix}.crate", archive, 64 * MIB)
        require(sha256(archive) == doc["checksum"], f"crates.io checksum mismatch: {name}")
        with archive.open("rb") as f:
            git = json.loads(tar_member(f, f"{prefix}/.cargo_vcs_info.json", 8 * 1024))["git"]
        require(git["sha1"] == sha and git.get("dirty", False) is False, f"wrong crate source commit: {name}")
    print(f"crates.io: {len(CRATES)} non-yanked crates match checksums and commit {sha}", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tag", required=True, help="release tag, e.g. v0.11")
    parser.add_argument("--commit", required=True, help="pinned 40-character tag commit")
    parser.add_argument("--run-id", required=True, type=int, help="pinned GitHub Release workflow run ID")
    parser.add_argument("--tested-zip", required=True, type=Path, help="original CI artifact ZIP")
    parser.add_argument("--go", action="store_true", help="explicitly enable public reads and the local smoke run")
    args = parser.parse_args()
    require(args.go, "wait for GO before invoking with --go")
    match = re.fullmatch(r"v((?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*))", args.tag)
    require(match is not None, "provide a canonical vMAJOR.MINOR release tag")
    version = f"{match.group(1)}.0"
    require(re.fullmatch(r"[0-9a-f]{40}", args.commit) is not None and args.run_id > 0,
            "provide exact tag commit and run ID")
    require(platform.system() == "Darwin" and platform.machine() == "arm64", "requires native macOS ARM64")
    with tempfile.TemporaryDirectory(prefix="semguard-release-") as tmp:
        work = Path(tmp).resolve()
        require_tag_and_run(args.tag, args.commit, args.run_id, work)
        tarballs = tested_tarballs(args.run_id, args.tested_zip, work)
        verify_npm(version, tarballs, work)
        verify_native(args.tag, work)
        host = verified_host_binary(tarballs, work)
        smoke_native(version, host, work)
        verify_crates(version, args.commit, work)
    print(f"PASS: {args.tag} release verification")


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, TypeError, OSError, subprocess.TimeoutExpired,
            zipfile.BadZipFile, tarfile.TarError) as error:
        print(f"FAIL: {error}", file=sys.stderr)
        sys.exit(1)
