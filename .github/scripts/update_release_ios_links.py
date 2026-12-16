#!/usr/bin/env python3
"""Append iOS install instructions and Download table row to a GitHub Release body.

cargo-dist generates the GitHub Release body solely from desktop Rust targets in
dist-workspace.toml. After the iOS Build workflow attaches `ipatool-ios.ipa`,
`ipatool-ios.ipa.sha256`, and (for stable releases) `altstore-source.json`, this
script idempotently updates the Release body so iOS appears alongside the
desktop installers and inside the Download table.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path


def patch_release_body(
    body: str, *, repo: str, tag: str, is_prerelease: bool = False
) -> str:
    """Idempotently add the iOS install subsection and Download table row."""
    ipa_url = f"https://github.com/{repo}/releases/download/{tag}/ipatool-ios.ipa"
    sha_url = (
        f"https://github.com/{repo}/releases/download/{tag}/ipatool-ios.ipa.sha256"
    )
    source_url = (
        f"https://github.com/{repo}/releases/latest/download/altstore-source.json"
    )
    sidestore_url = f"https://altdirect.app/?url={source_url}&r=sidestore"

    updated = body.replace("\r\n", "\n")

    # 1. Add `### Install on iOS` right before `## Download` (if `## Install` exists).
    if "### Install on iOS" not in updated and re.search(
        r"^## Install\b", updated, re.M
    ):
        if is_prerelease:
            ios_install_block = (
                "### Install on iOS (No-Jailbreak, No-JIT)\n\n"
                f"Download [`ipatool-ios.ipa`]({ipa_url}) and install with "
                "**LiveContainer**, **SideStore**, **AltStore**, **Sideloadly**, "
                "**TrollStore**, or **PlayCover**.\n\n"
            )
        else:
            ios_install_block = (
                "### Install on iOS (No-Jailbreak, No-JIT)\n\n"
                f"Sideload [`ipatool-ios.ipa`]({ipa_url}) directly, or subscribe in "
                "**SideStore / AltStore / LiveContainer / Feather / TrollApps**:\n\n"
                f"- **One-click SideStore**: [Add to SideStore]({sidestore_url})\n"
                f"- **Source URL**: `{source_url}`\n\n"
            )

        download_match = re.search(r"^## Download\b", updated, re.M)
        if download_match:
            prefix = updated[: download_match.start()].rstrip("\n")
            suffix = updated[download_match.start() :]
            updated = f"{prefix}\n\n{ios_install_block}{suffix}"
        else:
            updated = f"{updated.rstrip()}\n\n{ios_install_block}"

    # 2. Append the `ipatool-ios.ipa` row to the `## Download` Markdown table.
    ios_row = (
        f"| [ipatool-ios.ipa]({ipa_url}) "
        f"| iOS 15+ (arm64, No-Jailbreak / No-JIT) "
        f"| [checksum]({sha_url}) |"
    )

    download_match = re.search(
        r"(^## Download[^\n]*\n.*?)(?=^## |\Z)", updated, re.S | re.M
    )
    if download_match:
        section = download_match.group(1)
        if "[ipatool-ios.ipa]" not in section:
            lines = section.splitlines()
            last_row_idx = None
            for idx, line in enumerate(lines):
                if line.lstrip().startswith("|") and line.rstrip().endswith("|"):
                    last_row_idx = idx
            if last_row_idx is not None:
                lines.insert(last_row_idx + 1, ios_row)
                new_section = "\n".join(lines)
                if section.endswith("\n"):
                    new_section += "\n"
                updated = (
                    updated[: download_match.start(1)]
                    + new_section
                    + updated[download_match.end(1) :]
                )

    return updated


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--repo",
        default=os.environ.get("GITHUB_REPOSITORY", "Kosthi/ipatool-rs"),
        help="GitHub repository in owner/name format",
    )
    parser.add_argument(
        "--tag",
        required=True,
        help="GitHub Release tag to update (e.g. v0.5.0)",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Print the updated body without editing the GitHub Release",
    )
    args = parser.parse_args()

    meta = json.loads(
        subprocess.check_output(
            [
                "gh",
                "release",
                "view",
                args.tag,
                "--repo",
                args.repo,
                "--json",
                "body,isPrerelease",
            ],
            text=True,
        )
    )
    original_body = meta.get("body") or ""
    is_prerelease = bool(meta.get("isPrerelease"))

    patched_body = patch_release_body(
        original_body,
        repo=args.repo,
        tag=args.tag,
        is_prerelease=is_prerelease,
    )

    if args.dry_run:
        sys.stdout.write(patched_body)
        return 0

    if patched_body == original_body.replace("\r\n", "\n"):
        print(f"Release {args.tag} already contains iOS links; nothing to update.")
        return 0

    with tempfile.NamedTemporaryFile(
        mode="w", encoding="utf-8", suffix=".md", delete=False
    ) as tmp:
        tmp.write(patched_body)
        tmp_path = Path(tmp.name)

    try:
        subprocess.check_call(
            [
                "gh",
                "release",
                "edit",
                args.tag,
                "--repo",
                args.repo,
                "--notes-file",
                str(tmp_path),
            ]
        )
    finally:
        tmp_path.unlink(missing_ok=True)

    print(f"Updated GitHub Release {args.tag} body with iOS install & download links.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
