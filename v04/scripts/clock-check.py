#!/usr/bin/env python3
"""Read-only: is the clock account's time the header time of the block it names?

The resend rule (sdk::resend) takes the engine's clock reading for a transaction in block B to be
the header timestamp of block B - 1. The clock account holds (block_id, timestamp), so each sample
reads the account, then the header of the block it names, and compares the two timestamps. It also
prints the head, to show which block the account names relative to it. Sends nothing; no wallet.

With --order BLOCK it instead shows where block BLOCK writes the clock: the block's own timestamp
appears again in its body as the argument of the clock transaction, and that must come after every
other mention of the clock account, so the block's other transactions read the time of the block
before. (2026-12-19: block 18430, 2464 bytes, our Bid names the clock account at byte 284 and the
clock write is at byte 2365, last.)

usage: clock-check.py [URL] [SAMPLES] [SECONDS_BETWEEN]
       clock-check.py --order BLOCK [URL]
"""
import base64
import json
import struct
import sys
import time
import urllib.request

CLOCK_ACCOUNT = "4BdcjoXkq786TMWcBGGHqcxeLYMZmn17rL4eM9ZyRWNT"
HEADER_TIMESTAMP_OFFSET = 72  # block_id u64, prev hash 32, hash 32, then timestamp u64 (LE)


def rpc(url, method, params):
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).encode()
    request = urllib.request.Request(url, body, {"content-type": "application/json", "user-agent": "curl/8"})
    with urllib.request.urlopen(request, timeout=30) as reply:
        return json.load(reply)["result"]


def sample(url):
    states = rpc(url, "getAccount", [CLOCK_ACCOUNT])["data"]["actor_states"]
    if len(states) != 1:
        raise SystemExit(f"expected one actor on the clock account, found {len(states)}")
    block_id, clock_ms = struct.unpack("<QQ", bytes(next(iter(states.values()))))
    header_id, = struct.unpack_from("<Q", base64.b64decode(rpc(url, "getBlock", [block_id])), 0)
    header_ms, = struct.unpack_from("<Q", base64.b64decode(rpc(url, "getBlock", [block_id])), HEADER_TIMESTAMP_OFFSET)
    head = rpc(url, "getLastBlockId", [])
    same = header_id == block_id and header_ms == clock_ms
    print(f"clock names block {block_id} at {clock_ms} ms; header of block {header_id} says {header_ms} ms; "
          f"head {head}; {'equal' if same else 'DIFFERENT'}")
    return same


BASE58 = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"


def account_bytes(name):
    number = 0
    for char in name:
        number = number * 58 + BASE58.index(char)
    return number.to_bytes(32, "big")


def offsets(haystack, needle):
    found, at = [], haystack.find(needle)
    while at >= 0:
        found.append(at)
        at = haystack.find(needle, at + 1)
    return found


def order(url, block_id):
    block = base64.b64decode(rpc(url, "getBlock", [block_id]))
    stamp = block[HEADER_TIMESTAMP_OFFSET:HEADER_TIMESTAMP_OFFSET + 8]
    writes = [at for at in offsets(block, stamp) if at != HEADER_TIMESTAMP_OFFSET]
    mentions = offsets(block, account_bytes(CLOCK_ACCOUNT))
    if len(writes) != 1:
        raise SystemExit(f"block {block_id}: expected its timestamp once in the body, found {writes}")
    # The clock transaction names the account twice just before its argument; earlier mentions
    # are other transactions reading it.
    readers = [at for at in mentions if at < writes[0] - 256]
    last = writes[0] > max(mentions) and len(block) - writes[0] < 256
    print(f"block {block_id}: {len(block)} bytes; clock account named at {mentions}; clock written at "
          f"{writes[0]}; {len(readers)} earlier reader(s); the write is {'last' if last else 'NOT LAST'}")
    return last


def main():
    if len(sys.argv) > 2 and sys.argv[1] == "--order":
        url = sys.argv[3] if len(sys.argv) > 3 else "https://testnet.lez.logos.co"
        sys.exit(0 if order(url, int(sys.argv[2])) else 1)
    url = sys.argv[1] if len(sys.argv) > 1 else "https://testnet.lez.logos.co"
    samples = int(sys.argv[2]) if len(sys.argv) > 2 else 3
    pause = float(sys.argv[3]) if len(sys.argv) > 3 else 70.0
    results = []
    for n in range(samples):
        if n:
            time.sleep(pause)
        results.append(sample(url))
    sys.exit(0 if all(results) else 1)


if __name__ == "__main__":
    main()
