#!/usr/bin/env python3
"""The auction_engine module on a running network, driven through logosctl as another program would.

    v04/scripts/e2e.sh up && v04/scripts/e2e.sh deploy && v04/scripts/e2e.sh clients
    v04/module/tests/live.py --logosctl BIN --modules DIR --modules DIR

`--modules` names the `modules` directory of an installed module (`nix build ./v04/module#install`,
and `#install` of lez_core). The network and the wallet are the ones the `clients` stage left under
E2E_HOME. It starts a logosctl daemon with a session of its own and stops it at the end.

What it goes through: an empty lot and the debt auction that covers part of it; a price move that
makes one position unsafe, its liquidation, a partial bid (which first opens the bidder's collateral
account), the bid that ends the auction and the owner's claim; a surplus auction; and a few requests
that must be refused with nothing sent. Every figure a quote gave is compared with what the chain holds
afterwards.
"""

import argparse
import contextlib
import json
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path

RAY = 10**27
WAIT_S = 240


class Failed(Exception):
    """A check that did not hold, or a request the module refused."""


def expect(ok, what, got=None):
    if not ok:
        raise Failed(f"{what}: {got}")
    print(f"  ok: {what}", flush=True)


class Module:
    """auction_engine, called through a logosctl daemon."""

    def __init__(self, binary, session):
        self.command = [binary, "--config-dir", str(session)]

    def run(self, *args, check=True):
        done = subprocess.run(
            [*self.command, *args], capture_output=True, text=True, timeout=120, check=False
        )
        if check and done.returncode != 0:
            raise Failed(f"logosctl {args[0]} {args[1]}: {done.stdout}{done.stderr}")
        return done.stdout

    def call(self, method, request=None):
        args = [] if request is None else ["json:" + json.dumps(request)]
        reply = json.loads(self.run("call", "auction_engine", method, *args, "--json"))
        return reply.get("result", reply)

    def view(self, name, **fields):
        reply = self.call("view", {"view": name, **fields})
        if "error" in reply:
            raise Failed(f"{name}: {reply}")
        return reply

    def scan(self):
        while not self.call("rescan", {"max_blocks": 400})["done"]:
            pass

    def refused(self, action, why, **fields):
        reply = self.call("submit", {"action": action, **fields})
        error = reply.get("error")
        expect(error is not None and why in error, f"{action} is refused: {error}", reply)

    def send(self, action, **fields):
        """Submits and follows every step to its end; returns how many there were."""
        sent = self.call("submit", {"action": action, **fields})
        if "error" in sent:
            raise Failed(f"{action}: {sent}")
        end = time.monotonic() + WAIT_S
        while time.monotonic() < end:
            state = self.call("txStatus", {"txId": sent["txId"]})
            if "error" in state or state["state"] in ("reverted", "dropped"):
                raise Failed(f"{action}: {state}")
            if state["state"] == "included":
                print(f"  sent: {action}, {sent['steps']} step(s), block {state['block']}", flush=True)
                self.scan()
                return sent["steps"]
            time.sleep(2)
        raise Failed(f"{action}: not in a block after {WAIT_S} s")


class Names:
    """Account ids by the names the wallet has for them, and the balances the module shows."""

    def __init__(self, module):
        self.module = module
        rows = module.call("accounts")
        if rows and "error" in rows[0]:
            raise Failed(f"accounts: {rows[0]}")
        self.ids = {row["label"]: row["id"] for row in rows}

    def balances(self, name):
        for row in self.module.call("accounts"):
            if row.get("label") == name:
                return int(row["stable_balance"] or 0), int(row["coll_balance"] or 0)
        raise Failed(f"the wallet has no account {name}")


def position_of(module, names, owner):
    for row in module.view("at_risk")["items"]:
        if row["owner"] == names.ids[owner]:
            return row
    raise Failed(f"the scan found no position of {owner}")


def collateral_auction(m, names):
    print("a collateral auction")
    alice = position_of(m, names, "alice")
    expect(not alice["liquidatable"], "alice is safe at the first price", alice)
    m.refused("liquidate", "", position=alice["position"], keeper="keeper-coll")
    m.send("oracle_publish", price=str(RAY // 2), caller="payer")
    alice = position_of(m, names, "alice")
    expect(alice["liquidatable"], "alice is unsafe at the second price", alice)
    quote = m.view("quote_liquidation", position=alice["position"])
    rewarded = names.balances("keeper")[1]
    m.send("liquidate", position=alice["position"], keeper="keeper-coll")
    auction = m.view("auction", id=quote["auction"])
    expect(auction["lot"] == quote["lot"], "the auction opened with the quoted lot", auction)
    expect(auction["target"] == quote["amount_to_raise"], "and the quoted target", auction)
    reward = names.balances("keeper")[1] - rewarded
    expect(reward == int(quote["keeper_reward"]), "the keeper got the quoted reward", reward)

    bid = {
        "auction": quote["auction"],
        "bidder_stable": "bidder-stable",
        "bidder_collateral": "bidder-coll",
    }
    before = names.balances("bidder")[0]
    m.refused("bid", "", coin_in_max="100000", min_out=str(10**12), **bid)
    first = m.view("quote_bid", auction=quote["auction"], coin_in_max="100000")
    steps = m.send("bid", coin_in_max="100000", **bid)
    expect(steps == 2, "the first bid opens the collateral account first", steps)
    paid = before - names.balances("bidder")[0]
    got = names.balances("bidder")[1]
    expect(paid == int(first["charged"]), "the bid was charged what the quote said", paid)
    expect(got >= int(first["collateral_out"]), "and got at least the quoted collateral", got)
    steps = m.send("bid", coin_in_max="900000", **bid)
    expect(steps == 1, "the next bid is one transaction", steps)
    ended = m.view("auction", id=quote["auction"])
    expect(ended["kind"] == "settled", "the second bid ended the auction", ended)
    expect(ended["bids"] == 2, "both bids are counted", ended["bids"])
    expect(ended["shortfall"] == "0", "and nothing is missing", ended)

    claim = {"auction": quote["auction"], "owner": "alice-coll", "owner_holding": "alice-coll"}
    m.refused("claim_leftover", "owner", **{**claim, "owner": "bob-coll"})
    before = names.balances("alice")[1]
    m.send("claim_leftover", **claim)
    claimed = names.balances("alice")[1] - before
    expect(claimed == int(ended["leftover"]), "the owner claimed what was left", claimed)
    m.refused("claim_leftover", "", **claim)


def books_of(m):
    return m.view("overview")["accounting"]


def debt_auction(m, names):
    print("an empty lot and the debt auction for it")
    carol = position_of(m, names, "carol")
    expect(carol["liquidatable"], "carol is unsafe from the start", carol)
    quote = m.view("quote_liquidation", position=carol["position"])
    m.send("liquidate", position=carol["position"], keeper="keeper-coll")
    m.send("settle_empty", caller="keeper-coll", auction=quote["auction"])
    before = books_of(m)
    expect(int(before["unbacked_debt"]) > 0, "an empty lot leaves debt without backing", before)
    m.refused("start_surplus", "", caller="keeper-coll")
    m.send("start_debt", caller="keeper-coll")
    lot = books_of(m)["debt_lot_left"]
    take = m.view("quote_take_debt", amount=lot)
    expect(int(take["tokens"]) > 0, "a debt auction pays protocol tokens", take)
    m.send("take_debt", payer="taker-stable", receiver="taker-protocol", amount=lot)
    m.send("settle_debt", caller="keeper-coll")
    after = books_of(m)
    covered = int(before["unbacked_debt"]) - int(after["unbacked_debt"])
    expect(covered == int(lot), "and its lot covers that much of the debt", after)


def surplus_auction(m, names):
    print("the surplus auction")
    m.send("settle_debt", caller="keeper-coll")
    books = books_of(m)
    expect(books["unbacked_debt"] == "0", "the penalties covered the rest of the debt", books)
    m.send("start_surplus", caller="keeper-coll")
    lot = books_of(m)["surplus_lot_left"]
    before = names.balances("taker")[0]
    m.send("take_surplus", payer="taker-protocol", receiver="taker-stable", amount=lot)
    got = names.balances("taker")[0] - before
    expect(got == int(lot), "the taker got the whole lot", got)
    expect(not books_of(m)["surplus_live"], "and the auction ended")


def run(m, args):
    clients = Path(args.home) / "clients"
    state = Path(tempfile.mkdtemp(prefix="state-", dir=clients))
    print("the network and the wallet")
    ctx = {
        "deployment": str(clients / "deployment.json"),
        "state_dir": str(state),
        "wallet_home": str(Path(args.home) / "wallet"),
        "payer": "payer",
    }
    reply = m.call("configure", ctx)
    expect(reply.get("dev") is True, "the module accepts the deployment file", reply)
    reply = m.call("openWallet", {"password": args.password})
    expect("error" not in reply, "the wallet opens", reply)
    m.scan()
    names = Names(m)
    expect({"payer", "alice", "bidder"} <= names.ids.keys(), "it knows the accounts by name")
    debt_auction(m, names)
    collateral_auction(m, names)
    surplus_auction(m, names)


def arguments():
    parser = argparse.ArgumentParser(description=sys.modules["__main__"].__doc__.splitlines()[0])
    parser.add_argument("--logosctl", required=True)
    parser.add_argument("--modules", action="append", required=True)
    parser.add_argument("--home", default=os.environ.get("E2E_HOME", Path.home() / "lez-e2e/v041"))
    parser.add_argument("--password", default="")
    return parser


@contextlib.contextmanager
def daemon(args):
    """A daemon of its own with the module loaded, stopped at the end; yields its session directory."""
    with tempfile.TemporaryDirectory(prefix="auction-engine-live-") as session:
        module = Module(args.logosctl, session)
        config = Path(session) / "node.yaml"
        listed = "".join(f"  - {json.dumps(str(Path(d).resolve()))}\n" for d in args.modules)
        config.write_text(f"modules_dirs:\n{listed}", encoding="utf-8")
        module.run("daemon", "config", "set", str(config))
        module.run("daemon", "start", "--detach")
        try:
            module.run("module", "load", "auction_engine")
            yield session
        finally:
            module.run("daemon", "stop", check=False)


def main():
    args = arguments().parse_args()
    try:
        with daemon(args) as session:
            run(Module(args.logosctl, session), args)
    except Failed as err:
        print(f"live: {err}", file=sys.stderr)
        return 1
    print("live complete")
    return 0


if __name__ == "__main__":
    sys.exit(main())
