#!/usr/bin/env python3
"""Announce a GitHub Release in the ipatool-rs Telegram group's Releases topic.

Environment:
  GITHUB_REPOSITORY    owner/repo (set by Actions)
  RELEASE_TAG          tag to announce; empty means the latest release
  TELEGRAM_BOT_TOKEN   bot token from @BotFather (missing -> skip)
  TELEGRAM_CHAT_ID     group id or @username (default: @ipatool_rs)
  TELEGRAM_TOPIC_ID    message_thread_id of the Releases topic (optional)
  DRY_RUN              "true" prints the message instead of sending it
"""

import html
import json
import os
import re
import subprocess
import sys
import urllib.error
import urllib.request

# Telegram caps a message at 4096 characters; leave room for the header and footer.
MAX_NOTES = 3000


def fetch_release(repo, tag):
    args = ["gh", "release", "view", *([tag] if tag else []), "--repo", repo,
            "--json", "tagName,body,url,isPrerelease"]
    return json.loads(subprocess.check_output(args))


def inline(text):
    text = html.escape(text, quote=False)
    text = re.sub(r"`([^`]+)`", r"<code>\1</code>", text)
    text = re.sub(r"\*\*(.+?)\*\*", r"<b>\1</b>", text)
    return re.sub(r"\[([^\]]+)\]\((https?://[^)\s\"]+)\)", r'<a href="\2">\1</a>', text)


def release_notes(body):
    # dist appends install/download tables after the changelog; keep only the changelog.
    match = re.search(r"^## Release Notes[ \t]*$(.*?)(?=^## |\Z)", body, re.S | re.M)
    section = match.group(1) if match else body

    lines = []
    for raw in section.strip().splitlines():
        line = raw.rstrip()
        if not line:
            continue
        if heading := re.match(r"#{1,6}\s+(.*)", line):
            if lines:
                lines.append("")
            lines.append(f"<b>{inline(heading.group(1))}</b>")
        elif bullet := re.match(r"\s*[-*]\s+(.*)", line):
            lines.append(f"• {inline(bullet.group(1))}")
        else:
            lines.append(inline(line))

    # Cut on line boundaries so every HTML tag stays balanced.
    kept, size = [], 0
    for line in lines:
        if size + len(line) + 1 > MAX_NOTES:
            kept.append("…")
            break
        kept.append(line)
        size += len(line) + 1
    return "\n".join(kept).strip()


def build_message(release):
    tag = html.escape(release["tagName"])
    header = f"🚀 <b>ipatool-rs {tag}</b> is out!"
    if release["isPrerelease"]:
        header += " <i>(pre-release)</i>"
    parts = [header]
    if notes := release_notes(release["body"] or ""):
        parts.append(notes)
    parts.append(
        "<b>📦 Upgrade</b>\n"
        "<code>brew upgrade ipatool-rs</code>\n"
        "<code>scoop update ipatool-rs</code>\n"
        "<code>cargo binstall ipatool-rs</code>"
    )
    return "\n\n".join(parts)


def main():
    repo = os.environ["GITHUB_REPOSITORY"]
    release = fetch_release(repo, os.environ.get("RELEASE_TAG", "").strip())

    payload = {
        "chat_id": os.environ.get("TELEGRAM_CHAT_ID") or "@ipatool_rs",
        "text": build_message(release),
        "parse_mode": "HTML",
        "link_preview_options": {"is_disabled": True},
        "reply_markup": {"inline_keyboard": [[
            {"text": "📝 Release notes", "url": release["url"]},
            {"text": "⭐ Star on GitHub", "url": f"https://github.com/{repo}"},
        ]]},
    }
    if topic := os.environ.get("TELEGRAM_TOPIC_ID", "").strip():
        payload["message_thread_id"] = int(topic)

    token = os.environ.get("TELEGRAM_BOT_TOKEN", "").strip()
    if os.environ.get("DRY_RUN") == "true" or not token:
        if not token:
            print("::notice::TELEGRAM_BOT_TOKEN is not set; printing the announcement instead.")
        print(json.dumps(payload, ensure_ascii=False, indent=2))
        return

    request = urllib.request.Request(
        f"https://api.telegram.org/bot{token}/sendMessage",
        data=json.dumps(payload).encode(),
        headers={"Content-Type": "application/json"},
    )
    try:
        with urllib.request.urlopen(request, timeout=30) as response:
            result = json.load(response)
    except urllib.error.HTTPError as err:
        sys.exit(f"Telegram API error {err.code}: {err.read().decode(errors='replace')}")
    print(f"Announced {release['tagName']} as message {result['result']['message_id']}.")


if __name__ == "__main__":
    main()
