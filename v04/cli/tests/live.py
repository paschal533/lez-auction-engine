#!/usr/bin/env python3
"""auction-cli on a running network, as someone at a terminal would use it.

    v04/scripts/e2e.sh up && v04/scripts/e2e.sh deploy && v04/scripts/e2e.sh clients
    v04/cli/tests/live.py --cli target/debug/auction-cli --logosctl BIN --modules DIR --modules DIR

The other arguments, the network and the daemon are those of the module's own test
(v04/module/tests/live.py). This one goes through the same auctions by command, and checks what each
command printed and the code it ended with. It needs a fresh network.
"""

import importlib.util
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve()
SPEC = importlib.util.spec_from_file_location("live", HERE.parents[2] / "module/tests/live.py")
live = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(live)
expect, Failed = live.expect, live.Failed

# Refused before a plan was made, and refused by the wallet, which simulated the plan's step.
REFUSED, NOT_SENT = 1, 3


class Tool:
    """auction-cli with its options, one run a call."""

    def __init__(self, args, session):
        clients = Path(args.home) / "clients"
        state = tempfile.mkdtemp(prefix="cli-state-", dir=clients)
        self.command = [args.cli, "--logosctl", args.logosctl, "--session", str(session)]
        self.command += ["--deployment", str(clients / "deployment.json"), "--state-dir", state]
        self.command += ["--wallet-home", str(Path(args.home) / "wallet"), "--payer", "payer"]
        self.env = {**os.environ, "LEE_WALLET_PASSWORD": args.password}

    def run(self, *words, code=0):
        """Runs one command, which must end with `code`; returns what it printed."""
        line = [str(word) for word in words]
        done = subprocess.run(
            [*self.command, *line], capture_output=True, text=True, timeout=600, check=False, env=self.env
        )
        if done.returncode != code:
            raise Failed(f"{' '.join(line)}: code {done.returncode}\n{done.stdout}{done.stderr}")
        print(f"  ran: {' '.join(line[:2])}, code {code}", flush=True)
        return done.stdout if code == 0 else done.stderr

    def rows(self, *words):
        """The module's replies that a command got, one a line."""
        return [json.loads(line) for line in self.run("--json", *words).splitlines()]

    def one(self, *words):
        return self.rows(*words)[0]

    def held(self, name):
        for row in self.rows("accounts"):
            if row["label"] == name:
                return int(row["stable_balance"] or 0), int(row["coll_balance"] or 0)
        raise Failed(f"the wallet has no account {name}")

    def books(self):
        return self.one("config")["accounting"]


def debt_auction(t, carol):
    print("an empty lot and the debt auction for it")
    expect(carol in t.run("list-at-risk"), "carol is listed as at risk")
    quote = t.run("quote-liquidation", "--position", carol)
    expect("keeper reward" in quote, "a quote is readable", quote)
    t.run("liquidate", "--position", carol, "--keeper", "keeper-coll")
    auction = t.one("list-auctions")["id"]
    t.run("settle-empty", "--auction", auction, "--caller", "keeper-coll")
    expect("no live auctions" in t.run("list-auctions"), "the empty auction ended")
    t.run("start-surplus", "--caller", "keeper-coll", code=NOT_SENT)
    t.run("start-debt", "--caller", "keeper-coll")
    before = t.books()
    lot = before["debt_lot_left"]
    t.run("quote-take-debt", "--amount", lot)
    paid = ("--payer-account", "taker-stable", "--receiver", "taker-protocol")
    t.run("take-debt", *paid, "--amount", lot)
    covered = int(before["unbacked_debt"]) - int(t.books()["unbacked_debt"])
    expect(covered == int(lot), "the lot covered that much debt", covered)


def collateral_auction(t, alice):
    print("a collateral auction")
    t.run("dev", "oracle-publish", "--price", live.RAY // 2, "--caller", "payer")
    expect(alice in t.run("list-at-risk"), "alice is at risk at the new price")
    t.run("liquidate", "--position", alice, "--keeper", "keeper-coll")
    auction = t.one("list-auctions")["id"]
    ours = ("--bidder-stable", "bidder-stable", "--bidder-collateral", "bidder-coll")
    bid = ("bid", "--auction", auction, *ours, "--coin-in-max")
    t.run(*bid, 100_000, "--min-out", 10**12, code=REFUSED)
    quote = t.one("quote-bid", "--auction", auction, "--coin-in-max", 100_000)
    before = t.held("bidder")[0]
    said = t.run(*bid, 100_000)
    expect("step 2 of 2" in said, "the first bid opens the collateral account first", said)
    paid = before - t.held("bidder")[0]
    expect(paid == int(quote["charged"]), "and pays what the quote said", paid)
    t.run(*bid, 900_000)
    ended = t.rows("list-auctions", "--all")
    ended = next(row for row in ended if row["id"] == auction)
    expect(ended["kind"] == "settled", "the second bid ended the auction", ended)
    claim = ("claim-leftover", "--auction", auction, "--owner")
    t.run(*claim, "bob-coll", code=REFUSED)
    before = t.held("alice")[1]
    t.run(*claim, "alice-coll")
    claimed = t.held("alice")[1] - before
    expect(claimed == int(ended["leftover"]), "the owner claimed what was left", claimed)


def surplus_auction(t):
    print("the surplus auction")
    t.run("settle-debt", "--caller", "keeper-coll")
    t.run("start-surplus", "--caller", "keeper-coll")
    lot = t.books()["surplus_lot_left"]
    before = t.held("taker")[0]
    paid = ("--payer-account", "taker-protocol", "--receiver", "taker-stable")
    t.run("take-surplus", *paid, "--amount", lot)
    got = t.held("taker")[0] - before
    expect(got == int(lot), "the taker got the whole lot", got)


def main():
    parser = live.arguments()
    parser.add_argument("--cli", required=True)
    args = parser.parse_args()
    positions = json.loads((Path(args.home) / "clients/positions.json").read_text(encoding="utf-8"))
    try:
        with live.daemon(args) as session:
            tool = Tool(args, session)
            print("what it says about the network")
            expect("accounting:" in tool.run("config"), "config shows the books")
            expect("payer" in tool.run("accounts"), "accounts shows the wallet's names")
            debt_auction(tool, positions["carol-coll"])
            collateral_auction(tool, positions["alice-coll"])
            surplus_auction(tool)
            tool.run("dev", "token-transfer", "--from", "bidder-stable", "--to", "taker-stable", "--amount", 1)
            tool.run("observe-feed", "--caller", "keeper-coll")
            tool.run("check-solvency", "--caller", "keeper-coll")
    except Failed as err:
        print(f"live: {err}", file=sys.stderr)
        return 1
    print("live complete")
    return 0


if __name__ == "__main__":
    sys.exit(main())
