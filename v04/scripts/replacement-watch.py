#!/usr/bin/env python3
"""Read-only watcher: logs every block of a LEZ sequencer that is replaced after it was served.

testnet.sh waits CONFIRM_DEPTH blocks (default 16) before it counts a transaction as landed. That
default is a margin over what was seen on the public 0.4 testnet (a replacement that reached about
9 blocks on 2026-12-15), not a bound. This keeps looking: every POLL_S seconds it reads the newest
WINDOW blocks (getLastBlockId, getBlock) and compares each with what it read at that height before
(the block's bytes without the trailing bedrock_status byte). A difference is a replacement, and
its depth is head - height at the poll that found it. A poll finds a replacement up to POLL_S late,
so a logged depth can be one block more than the depth at which it happened, never less.

A replacement at ALERT_DEPTH or deeper is logged as ALERT: raise CONFIRM_DEPTH above it. Each
replacement and each hourly `alive` line also goes to stdout. Sends nothing; no wallet; no keys.

usage: replacement-watch.py LOG [HOURS] [URL] [ALERT_DEPTH]
       HOURS 0 (the default) runs until it is stopped; ALERT_DEPTH defaults to 10.
"""
import base64
import hashlib
import json
import sys
import time
import urllib.request

POLL_S = 20
WINDOW = 40
ALIVE_EVERY_POLLS = 180


def rpc(url, method, params):
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).encode()
    request = urllib.request.Request(url, body, {"content-type": "application/json", "user-agent": "curl/8"})
    with urllib.request.urlopen(request, timeout=30) as reply:
        return json.load(reply)["result"]


def read(url, height):
    """(digest, length) of block `height` without its status byte, or None if it is not served."""
    raw = rpc(url, "getBlock", [height])
    if raw is None:
        return None
    data = base64.b64decode(raw)
    return hashlib.sha256(data[:-1]).hexdigest()[:16], len(data)


def poll(url, seen, alert_depth, say):
    """One look at the newest WINDOW blocks. Returns (head, replacements found, deepest of them)."""
    head = rpc(url, "getLastBlockId", [])
    found, deepest = 0, 0
    for height in range(max(1, head - WINDOW + 1), head + 1):
        now = read(url, height)
        before = seen.get(height)
        depth = head - height
        if now is None:
            if before is not None:
                say(f"GONE height={height} depth={depth} head={head} was={before[0]}/{before[1]}B")
            continue
        if before is not None and before != now:
            found, deepest = found + 1, max(deepest, depth)
            kind = "ALERT REPLACED" if depth >= alert_depth else "REPLACED"
            say(f"{kind} height={height} depth={depth} head={head} "
                f"was={before[0]}/{before[1]}B now={now[0]}/{now[1]}B")
        seen[height] = now
    for height in [h for h in seen if h < head - 4 * WINDOW]:
        del seen[height]
    return head, found, deepest


def main():
    if len(sys.argv) < 2:
        raise SystemExit(__doc__)
    log_path = sys.argv[1]
    hours = float(sys.argv[2]) if len(sys.argv) > 2 else 0.0
    url = sys.argv[3] if len(sys.argv) > 3 else "https://testnet.lez.logos.co"
    alert_depth = int(sys.argv[4]) if len(sys.argv) > 4 else 10
    end = time.time() + hours * 3600 if hours > 0 else float("inf")
    seen = {}
    polls = replaced = errors = max_depth = 0
    with open(log_path, "a", buffering=1) as log:
        def say(text):
            line = time.strftime("%Y-%m-%dT%H:%M:%SZ ", time.gmtime()) + text
            log.write(line + "\n")
            print(line, flush=True)

        say(f"start url={url} window={WINDOW} poll={POLL_S}s hours={hours or 'until stopped'} alert_depth={alert_depth}")
        try:
            while time.time() < end:
                try:
                    head, found, deepest = poll(url, seen, alert_depth, say)
                    replaced, max_depth, polls = replaced + found, max(max_depth, deepest), polls + 1
                    if polls % ALIVE_EVERY_POLLS == 0:
                        say(f"alive polls={polls} head={head} replaced={replaced} max_depth={max_depth} errors={errors}")
                except Exception as err:  # a failed read is logged and the watch goes on
                    errors += 1
                    log.write(time.strftime("%Y-%m-%dT%H:%M:%SZ ", time.gmtime()) + f"ERROR {type(err).__name__}: {err}\n")
                time.sleep(POLL_S)
        except KeyboardInterrupt:
            pass
        say(f"end polls={polls} replaced={replaced} max_depth={max_depth} errors={errors}")


if __name__ == "__main__":
    main()
