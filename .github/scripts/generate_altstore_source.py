#!/usr/bin/env python3
"""Generate an AltStore / SideStore compatible source JSON from GitHub Releases.

The resulting `altstore-source.json` is uploaded as a GitHub Release asset on
every non-prerelease tag so that SideStore, AltStore Classic, LiveContainer,
Feather, StikStore, and TrollApps can subscribe to a permanent URL:

  https://github.com/<owner>/<repo>/releases/latest/download/altstore-source.json
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import subprocess
import sys
import urllib.error
import urllib.request
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

IPA_ASSET_NAME = "ipatool-ios.ipa"
SHA256_ASSET_NAME = "ipatool-ios.ipa.sha256"
SOURCE_ASSET_NAME = "altstore-source.json"
MIN_OS_VERSION = "15.0"
BUILD_VERSION = "1"
TINT_COLOR = "#1A73ED"

APP_DESCRIPTION = (
    "Search, downgrade, and download official App Store IPA files directly on "
    "your iPhone or iPad — no jailbreak, no JIT, and no computer pairing required.\n\n"
    "Highlights:\n"
    "• Zero-JIT Unicorn-TCI engine handles Apple auth/v1/native SAP & Store ADI on-device\n"
    "• 5-platform support (iPhone, iPad, tvOS, macOS .pkg, visionOS) across 147 storefronts\n"
    "• List historical version IDs and downgrade apps without iTunes\n"
    "• Resumable HTTP Range downloads with automatic CDN URL refresh\n"
    "• On-device loopback 127.0.0.1 OTA installer, TrollStore detection, and Share Sheet export\n"
    "• English and Simplified Chinese localization\n\n"
    "Note: First login downloads ~35 MB of Apple signing assets once and caches them locally. "
    "Downloaded IPAs retain official FairPlay DRM tied to your own Apple ID."
)

SHA256_RE = re.compile(r"\b([0-9a-fA-F]{64})\b")


def strip_markdown(text: str) -> str:
    """Convert light Markdown from release notes into readable plain text."""
    # Links: [label](url) -> label
    text = re.sub(r"\[([^\]]+)\]\([^)\s]+\)", r"\1", text)
    # Bold / italic / inline code markers
    text = re.sub(r"\*\*([^*]+)\*\*", r"\1", text)
    text = re.sub(r"`([^`]+)`", r"\1", text)
    return text


def extract_release_notes(body: str, version: str) -> str:
    """Extract only the changelog notes, dropping cargo-dist download tables."""
    if not body:
        return f"ipatool {version}"
    match = re.search(r"^## Release Notes[ \t]*$(.*?)(?=^## |\Z)", body, re.S | re.M)
    section = match.group(1) if match else body
    lines: list[str] = []
    for raw in section.strip().splitlines():
        line = raw.rstrip()
        if not line:
            if lines and lines[-1] != "":
                lines.append("")
            continue
        if heading := re.match(r"#{1,6}\s+(.*)", line):
            lines.append(strip_markdown(heading.group(1)).strip())
        elif bullet := re.match(r"\s*[-*]\s+(.*)", line):
            lines.append(f"• {strip_markdown(bullet.group(1)).strip()}")
        else:
            lines.append(strip_markdown(line).strip())
    result = "\n".join(lines).strip()
    return result or f"ipatool {version}"


def normalize_version(tag: str) -> str:
    return re.sub(r"^v(?=\d)", "", tag.strip())


def parse_semver_key(version: str) -> tuple[int, ...]:
    nums = [int(part) for part in re.findall(r"\d+", version)]
    return tuple(nums) if nums else (0,)


def parse_sha256_text(text: str) -> str | None:
    match = SHA256_RE.search(text)
    return match.group(1).lower() if match else None


def compute_sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def read_local_sha256(ipa_path: Path, sha256_path: Path | None) -> str:
    if sha256_path and sha256_path.is_file():
        parsed = parse_sha256_text(sha256_path.read_text(encoding="utf-8"))
        if parsed:
            return parsed
    return compute_sha256(ipa_path)


def fetch_remote_sha256(url: str) -> str | None:
    req = urllib.request.Request(
        url, headers={"User-Agent": "ipatool-rs altstore source generator"}
    )
    try:
        with urllib.request.urlopen(req, timeout=10) as resp:
            return parse_sha256_text(resp.read().decode("utf-8", errors="replace"))
    except (urllib.error.URLError, TimeoutError, OSError):
        return None


def fetch_github_releases(repo: str) -> list[dict[str, Any]]:
    out = subprocess.check_output(
        ["gh", "api", "--paginate", "--slurp", f"repos/{repo}/releases"],
        text=True,
    )
    pages = json.loads(out)
    merged: list[dict[str, Any]] = []
    for page in pages:
        if isinstance(page, list):
            merged.extend(page)
    return merged


def fetch_single_release(repo: str, tag: str) -> dict[str, Any] | None:
    try:
        out = subprocess.check_output(
            ["gh", "api", f"repos/{repo}/releases/tags/{tag}"],
            text=True,
        )
        return json.loads(out)
    except subprocess.CalledProcessError:
        return None


def build_version_entry(
    *,
    repo: str,
    tag: str,
    published_at: str,
    body: str,
    size: int,
    sha256: str | None,
) -> dict[str, Any]:
    version = normalize_version(tag)
    entry: dict[str, Any] = {
        "version": version,
        "buildVersion": BUILD_VERSION,
        "date": published_at,
        "localizedDescription": extract_release_notes(body, version),
        "downloadURL": f"https://github.com/{repo}/releases/download/{tag}/{IPA_ASSET_NAME}",
        "size": size,
        "minOSVersion": MIN_OS_VERSION,
    }
    if sha256:
        entry["sha256"] = sha256
    return entry


def build_source(
    *,
    repo: str,
    releases: list[dict[str, Any]],
    current_tag: str | None = None,
    current_release: dict[str, Any] | None = None,
    ipa_path: Path | None = None,
    sha256_path: Path | None = None,
    fetch_remote_hashes: bool = True,
) -> dict[str, Any]:
    owner = repo.split("/", 1)[0]
    by_tag: dict[str, tuple[str, dict[str, Any]]] = {}

    for rel in releases:
        if rel.get("draft") or rel.get("prerelease"):
            continue
        tag = rel.get("tag_name") or ""
        if not tag:
            continue
        assets = {a.get("name"): a for a in rel.get("assets", [])}
        ipa_asset = assets.get(IPA_ASSET_NAME)
        if not ipa_asset:
            continue

        sha256 = None
        if fetch_remote_hashes and tag != current_tag:
            sha_asset = assets.get(SHA256_ASSET_NAME)
            if sha_asset and sha_asset.get("browser_download_url"):
                sha256 = fetch_remote_sha256(sha_asset["browser_download_url"])

        published_at = (
            rel.get("published_at")
            or rel.get("created_at")
            or datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
        )
        entry = build_version_entry(
            repo=repo,
            tag=tag,
            published_at=published_at,
            body=rel.get("body") or "",
            size=int(ipa_asset.get("size") or 0),
            sha256=sha256,
        )
        by_tag[tag] = (published_at, entry)

    if current_tag and ipa_path:
        rel_meta = current_release or next(
            (r for r in releases if r.get("tag_name") == current_tag), {}
        )
        if not rel_meta.get("draft") and not rel_meta.get("prerelease"):
            published_at = (
                rel_meta.get("published_at")
                or rel_meta.get("created_at")
                or datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
            )
            size = ipa_path.stat().st_size
            sha256 = read_local_sha256(ipa_path, sha256_path)
            entry = build_version_entry(
                repo=repo,
                tag=current_tag,
                published_at=published_at,
                body=rel_meta.get("body") or "",
                size=size,
                sha256=sha256,
            )
            by_tag[current_tag] = (published_at, entry)

    if not by_tag:
        raise RuntimeError(
            f"No eligible non-prerelease GitHub Releases with {IPA_ASSET_NAME} found for {repo}"
        )

    ordered = sorted(
        by_tag.values(),
        key=lambda item: (item[0], parse_semver_key(item[1]["version"])),
        reverse=True,
    )
    versions = [entry for _, entry in ordered]
    latest = versions[0]

    icon_url = (
        f"https://raw.githubusercontent.com/{repo}/master/"
        "ios/Assets.xcassets/AppIcon.appiconset/AppIcon-1024x1024.png"
    )
    source_url = (
        f"https://github.com/{repo}/releases/latest/download/{SOURCE_ASSET_NAME}"
    )

    return {
        "name": "ipatool-rs",
        "identifier": "rs.ipatool.source",
        "sourceURL": source_url,
        "website": f"https://github.com/{repo}",
        "subtitle": "Official AltStore & SideStore source for ipatool (No-JIT iOS App).",
        "description": (
            "Official source for ipatool-rs — search, downgrade, and download official "
            "App Store IPAs directly on iPhone and iPad with zero JIT and no jailbreak."
        ),
        "tintColor": TINT_COLOR,
        "iconURL": icon_url,
        "apps": [
            {
                "name": "ipatool",
                "bundleIdentifier": "rs.ipatool.ios",
                "developerName": owner,
                "subtitle": "No-JIT App Store IPA downloader & downgrader",
                "localizedDescription": APP_DESCRIPTION,
                "iconURL": icon_url,
                "tintColor": TINT_COLOR,
                "category": "utilities",
                "beta": False,
                "screenshotURLs": [],
                "version": latest["version"],
                "versionDate": latest["date"],
                "versionDescription": latest["localizedDescription"],
                "downloadURL": latest["downloadURL"],
                "size": latest["size"],
                "versions": versions,
                "appPermissions": {
                    "entitlements": [],
                    "privacy": {},
                },
            }
        ],
        "news": [],
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--repo",
        default=os.environ.get("GITHUB_REPOSITORY", "Kosthi/ipatool-rs"),
        help="GitHub repository in owner/name format",
    )
    parser.add_argument(
        "--current-tag",
        default=None,
        help="Tag currently being uploaded (ensures exact local size/sha256)",
    )
    parser.add_argument(
        "--ipa-path",
        type=Path,
        default=None,
        help="Path to the freshly built ipatool-ios.ipa for --current-tag",
    )
    parser.add_argument(
        "--sha256-path",
        type=Path,
        default=None,
        help="Optional path to ipatool-ios.ipa.sha256 for --current-tag",
    )
    parser.add_argument(
        "--output",
        type=Path,
        required=True,
        help="Output path for altstore-source.json",
    )
    args = parser.parse_args()

    releases = fetch_github_releases(args.repo)
    current_release = (
        fetch_single_release(args.repo, args.current_tag) if args.current_tag else None
    )
    source = build_source(
        repo=args.repo,
        releases=releases,
        current_tag=args.current_tag,
        current_release=current_release,
        ipa_path=args.ipa_path,
        sha256_path=args.sha256_path,
    )

    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(
        json.dumps(source, indent=2, ensure_ascii=False) + "\n",
        encoding="utf-8",
    )
    print(
        f"Generated {args.output} with {len(source['apps'][0]['versions'])} version(s) "
        f"(latest: {source['apps'][0]['version']})."
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
