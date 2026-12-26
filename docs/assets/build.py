#!/usr/bin/env python3
"""Draws the README pictures, each in a light and a dark version.

usage: python3 docs/assets/build.py            write the pictures
       python3 docs/assets/build.py --check    exit 1 if a committed picture differs from this script

Change the words or the shapes here, never in the .svg files. Standard library only.
Pictures carry no version, date or test count, so that they go out of date slowly.
"""
import os
import sys
from html import escape

HERE = os.path.dirname(os.path.abspath(__file__))
FONT = "-apple-system, BlinkMacSystemFont, 'Segoe UI', 'Noto Sans', Helvetica, Arial, sans-serif"

THEMES = {
    "light": dict(bg="#f6f8fa", card="#ffffff", line="#d1d9e0", text="#1f2328", soft="#59636e",
                  arrow="#818b98", grid="#e4e8ec",
                  teal="#0f766e", teal_bg="#e6f6f3", amber="#8a5a00", amber_bg="#fdf3dc",
                  rose="#a8326b", rose_bg="#fcebf3", violet="#5b43c4", violet_bg="#efecfd"),
    "dark": dict(bg="#151b23", card="#0d1117", line="#3d444d", text="#f0f6fc", soft="#a5afba",
                 arrow="#7d8590", grid="#262c36",
                 teal="#4fd1bd", teal_bg="#10302d", amber="#e8b64c", amber_bg="#33270d",
                 rose="#f08cbb", rose_bg="#3a1a2a", violet="#b3a4ff", violet_bg="#251f47"),
}


class Picture:
    def __init__(self, theme, height, title, desc):
        self.c, self.out, self.height = THEMES[theme], [], height
        self.title, self.desc = title, desc
        self.rect(0.5, 0.5, 1199, height - 1, "bg", "line", 16)

    def rect(self, x, y, w, h, fill="card", stroke="line", r=10, dash=False, width=1):
        extra = ' stroke-dasharray="6 5"' if dash else ""
        self.out.append(f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="{r}" fill="{self.c[fill]}" '
                        f'stroke="{self.c[stroke]}" stroke-width="{width}"{extra}/>')

    def text(self, x, y, words, size=17, color="text", weight=400, anchor="start"):
        self.out.append(f'<text x="{x}" y="{y}" font-size="{size}" font-weight="{weight}" '
                        f'fill="{self.c[color]}" text-anchor="{anchor}">{escape(words)}</text>')

    def lines(self, x, y, rows, size=17, color="soft", step=24, anchor="start"):
        for i, row in enumerate(rows):
            self.text(x, y + i * step, row, size, color, 400, anchor)

    def path(self, d, color="arrow", width=2, fill="none", dash=False):
        extra = ' stroke-dasharray="6 5"' if dash else ""
        filled = self.c.get(fill, fill)
        self.out.append(f'<path d="{d}" fill="{filled}" stroke="{self.c[color]}" stroke-width="{width}" '
                        f'stroke-linejoin="round" stroke-linecap="round"{extra}/>')

    def arrow(self, points, color="arrow", dash=False):
        """A line through the points with a head at the last one. The last leg is horizontal or vertical."""
        (px, py), (x, y) = points[-2], points[-1]
        dx, dy = (x > px) - (x < px), (y > py) - (y < py)
        ends = points[:-1] + [(x - 8 * dx, y - 8 * dy)]
        self.path("M" + " L".join(f"{a} {b}" for a, b in ends), color, 2, "none", dash)
        bx, by = x - 11 * dx, y - 11 * dy
        self.out.append(f'<polygon points="{x},{y} {bx - 6 * dy},{by - 6 * dx} {bx + 6 * dy},{by + 6 * dx}" '
                        f'fill="{self.c[color]}"/>')

    def dot(self, x, y, r, fill, stroke="card"):
        self.out.append(f'<circle cx="{x}" cy="{y}" r="{r}" fill="{self.c[fill]}" stroke="{self.c[stroke]}" '
                        f'stroke-width="3"/>')

    def chip(self, x, y, w, words, tone):
        self.rect(x, y, w, 36, f"{tone}_bg", tone, 18)
        self.text(x + w / 2, y + 24, words, 17, tone, 600, "middle")

    def card(self, x, y, w, h, head, rows, tone=None, size=17):
        self.rect(x, y, w, h, f"{tone}_bg" if tone else "card", tone or "line")
        self.text(x + 18, y + 32, head, 19, tone or "text", 600)
        self.lines(x + 18, y + 60, rows, size)

    def svg(self):
        return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1200 {self.height}" role="img" '
                f'aria-labelledby="t d" font-family="{FONT}">\n<title id="t">{escape(self.title)}</title>\n'
                f'<desc id="d">{escape(self.desc)}</desc>\n' + "\n".join(self.out) + "\n</svg>\n")


def hero(theme):
    p = Picture(theme, 330, "LEZ Auction Engine",
                "Banner. The discount of a collateral auction grows with time, then holds. Bidders fill it in parts.")
    p.text(56, 108, "LEZ Auction Engine", 52, "text", 700)
    p.lines(58, 152, ["Liquidations and auctions for an over-collateralised", "stablecoin on the Logos Execution Zone"],
            22, "soft", 31)
    p.chip(58, 222, 122, "Collateral", "teal")
    p.chip(192, 222, 100, "Surplus", "amber")
    p.chip(304, 222, 80, "Debt", "rose")
    p.chip(396, 222, 136, "Private bids", "violet")
    # An example schedule, the one the app shows: 2 % rising to 10 % over 45 minutes, then held.
    p.rect(664, 40, 488, 250)
    p.text(688, 72, "Discount of one auction", 17, "text", 600)
    x0, x1, y0 = 744, 1128, 240
    for share in (2, 4, 6, 8, 10):
        y = y0 - share * 14
        p.path(f"M{x0} {y} L{x1} {y}", "grid", 1)
        if share in (2, 6, 10):
            p.text(x0 - 12, y + 6, f"{share} %", 16, "soft", 400, "end")
    knee = x0 + 270
    p.path(f"M{x0} 240 L{x0} 212 L{knee} 100 L{x1} 100 L{x1} 240 Z", "teal_bg", 1, "teal_bg")
    p.path(f"M{x0} 212 L{knee} 100 L{x1} 100", "teal", 3)
    p.path(f"M{x0} 240 L{x1} 240", "arrow", 1.5)
    for x, y in ((x0 + 90, 212 - 112 / 3), (x0 + 180, 212 - 224 / 3), (x0 + 324, 100)):
        p.dot(x, y, 8, "teal")
    p.text(x0 + 190, 166, "partial bids", 16, "soft")
    p.text(x0 + 324, 130, "final bid", 16, "soft", 400, "middle")
    p.text(x0, 268, "0", 16, "soft", 400, "middle")
    p.text(knee, 268, "45 min", 16, "soft", 400, "middle")
    return p.svg()


def lifecycle(theme):
    p = Picture(theme, 544, "Life of a liquidation",
                "An unsafe position is liquidated by anyone. A collateral auction opens and bidders fill it. When it "
                "settles, debt is burned and the owner claims what is left. The penalty goes to a buffer that surplus "
                "auctions sell. A shortfall is covered by the buffer first, then by a debt auction. If nothing can cover "
                "it, the engine asks the stablecoin to stop new debt.")
    p.text(32, 44, "A liquidation, from start to end", 19, "text", 600)
    steps = [
        ("1  Unsafe position", ["Its collateral ratio", "falls below the", "stablecoin's minimum."], None),
        ("2  Liquidation", ["Anyone can start it.", "The keeper who does", "earns a reward."], None),
        ("3  Auction opens", ["The discount starts", "low and grows with", "time. No expiry."], "teal"),
        ("4  Bids", ["Any part of the lot.", "The price is read", "again on every bid."], "teal"),
        ("5  Settled", ["Debt is burned. The", "owner claims what", "is left over."], None),
    ]
    for i, (head, rows, tone) in enumerate(steps):
        x = 32 + i * 232
        p.card(x, 66, 208, 144, head, rows, tone)
        if i:
            p.arrow([(x - 24, 138), (x, 138)])
    p.text(32, 248, "What happens to the rest", 19, "text", 600)
    p.arrow([(1064, 210), (1064, 268), (212, 268), (212, 294)])
    p.arrow([(794, 268), (794, 294)])
    p.card(32, 294, 360, 90, "The penalty was collected", ["It goes to the engine's buffer."])
    p.card(420, 294, 748, 90, "The auction fell short", ["The buffer pays for it first."])
    for x in (212, 600, 988):
        p.arrow([(x, 384), (x, 408)])
    p.card(32, 408, 360, 108, "Surplus auction", ["Sells buffer coin for protocol tokens,", "then burns them."], "amber")
    p.card(420, 408, 360, 108, "Debt auction", ["Mints protocol tokens and sells them", "for coin that covers the debt."], "rose")
    p.card(808, 408, 360, 108, "Freeze", ["If nothing can cover it, the engine", "asks the stablecoin to stop new debt."])
    return p.svg()


def private_bids(theme):
    p = Picture(theme, 560, "Two ways to bid privately",
                "First way: a private account funds a one-time public account, which bids. The engine pays the "
                "collateral to a second private account and the rest goes back to the first. Second way: one "
                "transaction pays from the private account and bids, with its proof made ahead of time. In both, the "
                "auction, the amounts and the time are public, and who paid and who holds the collateral are not.")
    # Legend
    p.rect(32, 24, 22, 22, "violet_bg", "violet", 5)
    p.text(64, 41, "private account", 17, "soft")
    p.rect(216, 24, 22, 22, "teal_bg", "teal", 5)
    p.text(248, 41, "public on the chain", 17, "soft")

    def lane(y, h, head, sub):
        p.rect(24, y, 1152, h, "card", "line", 12)
        p.text(48, y + 34, head, 19, "text", 600)
        p.text(48, y + 60, sub, 17, "soft")

    lane(64, 226, "With a one-time account",
         "Up to six proofs for each bid. The money can be in place before there is an auction.")
    y = 146
    p.card(48, y, 212, 78, "First account", ["Holds the coin"], "violet")
    p.card(376, y, 212, 78, "One-time account", ["Used for one bid"], "teal")
    p.card(688, y, 180, 78, "Auction", ["An ordinary bid"], "teal")
    p.card(960, y, 192, 78, "Second account", ["Gets collateral"], "violet")
    p.arrow([(260, y + 38), (376, y + 38)])
    p.text(318, y + 28, "fund", 16, "soft", 400, "middle")
    p.arrow([(588, y + 38), (688, y + 38)])
    p.text(638, y + 28, "bid", 16, "soft", 400, "middle")
    p.arrow([(868, y + 38), (960, y + 38)])
    p.text(914, y + 28, "pay", 16, "soft", 400, "middle")
    p.arrow([(482, y + 78), (482, y + 112), (154, y + 112), (154, y + 78)], dash=True)
    p.text(318, y + 134, "what the bid did not spend goes back", 16, "soft", 400, "middle")

    lane(306, 168, "In one transaction",
         "One proof to bid, made ahead for a moment the bidder picks. A later one claims the collateral.")
    y = 380
    p.card(48, y, 212, 78, "First account", ["Holds the coin"], "violet")
    p.card(688, y, 180, 78, "Auction", ["An ordinary bid"], "teal")
    p.card(960, y, 192, 78, "Second account", ["Gets collateral"], "violet")
    p.arrow([(260, y + 38), (688, y + 38)])
    p.text(474, y + 28, "pay and bid together, with no account in between", 16, "soft", 400, "middle")
    p.arrow([(868, y + 38), (960, y + 38)])
    p.text(914, y + 28, "pay", 16, "soft", 400, "middle")

    p.text(32, 508, "Everyone can see", 17, "teal", 600)
    p.text(196, 508, "the auction, every amount and the time of the bid.", 17, "soft")
    p.text(32, 536, "Not shown", 17, "violet", 600)
    p.text(196, 536, "which private account paid, or which one holds the collateral afterwards.", 17, "soft")
    return p.svg()


def architecture(theme):
    p = Picture(theme, 596, "Architecture",
                "Clients on top, engines in the middle and shared decision code at the bottom. The 0.4 SDK, with "
                "private bids, drives the 0.4 engine. The command line tool and the Basecamp app drive the v0.2.4 "
                "engine. Both engines use auction_core. The 0.4 engine also uses risk_core. The "
                "engines talk to the stablecoin, the price oracle, the token program and the clock.")
    for y, words in ((46, "CLIENTS"), (192, "ENGINES"), (416, "DECISIONS")):
        p.text(32, y, words, 16, "soft", 600)
    # The dashed box holds both engines
    p.rect(20, 202, 856, 178, "bg", "line", 14, True)
    # Clients
    p.card(32, 60, 400, 90, "0.4 SDK", ["Plans, simulates, sends, confirms, bids privately"], "violet", 16)
    p.card(464, 60, 176, 90, "auction-cli", ["Command line"], None, 16)
    p.card(656, 60, 208, 90, "Basecamp app", ["Screens and module"], None, 16)
    p.arrow([(232, 150), (232, 212)])
    p.arrow([(552, 150), (552, 212)])
    p.arrow([(760, 150), (760, 212)])
    # Engines
    p.rect(32, 212, 400, 156, "teal_bg", "teal")
    p.text(50, 244, "0.4 engine", 19, "teal", 600)
    p.text(414, 244, "main line of work", 16, "soft", 400, "end")
    for x, y, words in ((50, 262, "Config"), (238, 262, "Collateral"), (50, 312, "Auctions"), (238, 312, "Accounting")):
        p.rect(x, y, 176, 40, "card", "line", 8)
        p.text(x + 88, y + 26, words, 17, "text", 400, "middle")
    p.rect(464, 212, 400, 156)
    p.text(482, 244, "v0.2.4 engine", 19, "text", 600)
    p.lines(482, 276, ["One program with 17 instructions.", "The app and the command line tool", "still run on this one."], 17)
    # Outside programs
    p.rect(912, 60, 256, 320)
    p.text(930, 92, "Programs they use", 19, "text", 600)
    for i, (head, sub) in enumerate((("Stablecoin", "positions, seizure, freeze"), ("Price oracle", "collateral price"),
                                     ("Token program", "pay, burn, mint"), ("Clock", "chain time"))):
        y = 122 + i * 62
        p.text(930, y + 6, head, 17, "text", 600)
        p.text(930, y + 28, sub, 16, "soft")
    p.arrow([(876, 290), (912, 290)])
    # Decision code
    p.arrow([(148, 368), (148, 430)])
    p.arrow([(664, 368), (664, 430)])
    p.card(32, 430, 400, 116, "risk_core",
           ["Average price, pause levels, health cap,", "liquidation in parts, mint limit"])
    p.card(464, 430, 400, 116, "auction_core", ["Discounts, quotes, fills, rounding", "and the state of each auction"], "teal")
    p.arrow([(432, 488), (464, 488)])
    p.lines(912, 456, ["Pure Rust that knows nothing", "about the chain, so every rule", "can be tested on its own."], 17)
    p.text(32, 576, "Both engines share auction_core. Each arrow points at what a part uses.", 16, "soft")
    return p.svg()


PICTURES = {"hero": hero, "lifecycle": lifecycle, "private-bids": private_bids, "architecture": architecture}


def main(argv):
    check, stale = argv == ["--check"], []
    if argv and not check:
        print(__doc__)
        return 2
    for name, draw in PICTURES.items():
        for theme in THEMES:
            path = os.path.join(HERE, f"{name}-{theme}.svg")
            wanted = draw(theme)
            if check:
                have = open(path, encoding="utf-8").read() if os.path.exists(path) else ""
                if have != wanted:
                    stale.append(os.path.basename(path))
            else:
                with open(path, "w", encoding="utf-8", newline="\n") as f:
                    f.write(wanted)
    if stale:
        print("stale pictures: " + ", ".join(stale) + ". Run python3 docs/assets/build.py")
        return 1
    print("pictures: " + ("current" if check else "written"))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
