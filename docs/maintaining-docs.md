# Keeping the documents current

What to update after each kind of change. The README says what is true today in plain words. Detail, dates and run
numbers go in the documents it links to, so that few lines have to change.

## After each kind of change

| When this changes | Update |
|---|---|
| Tests added or removed | The count block in the README, with `python3 scripts/count-tests.py --markdown`. CI fails if it drifts. |
| Something runs somewhere new, such as a sequencer, CI or the public testnet | "Where it stands" and "What is missing" in the README, [evidence/README.md](evidence/README.md), [rfp-014-status.md](rfp-014-status.md), the notes in [REQUIREMENTS.md](../REQUIREMENTS.md) |
| A public testnet run | The same, and [DEPLOYMENTS.md](../DEPLOYMENTS.md) with the program addresses, and [testnet-v04.md](architecture/testnet-v04.md) with blocks and transactions |
| Private bids | "Private bids" in the README, [PRIVACY.md](PRIVACY.md), the private bid sections of [v04/README.md](../v04/README.md) and [THREAT_MODEL.md](../THREAT_MODEL.md) |
| The app moves to 0.4 | "Where it stands", "The Basecamp app" and "Dependencies" in the README, new screenshots, the architecture picture, [basecamp-app.md](architecture/basecamp-app.md) |
| Logos adds a liquidation instruction, or takes our hooks | "Where it stands" in the README, [dependencies.md](dependencies.md), the README in [`patches/stablecoin-v04`](../patches/stablecoin-v04) |
| A version of LEZ, risc0, Rust, SPEL or a Logos program | "Dependencies" and the LEZ badge in the README, [dependencies.md](dependencies.md), [ci.md](architecture/ci.md) |
| A function or a reply of the 0.4 library or module | [client-v04.md](architecture/client-v04.md), and [v04/cli/README.md](../v04/cli/README.md) if a command changes. For the C header, `UPDATE_HEADER=1 cargo test -p auction_ffi --test abi` in `v04/` |
| A new decision | An entry in [design-log.md](design-log.md). If it adds or changes a protection, also "How a liquidation works" in the README and [overview.md](architecture/overview.md) |
| Cycle costs | [v04/CYCLES.md](../v04/CYCLES.md) first, then the table in [evidence/README.md](evidence/README.md) and "Cost" in the README |
| A message or a state of the 0.4 engine | `cargo run -p idl_gen` in `v04/`. A test in CI fails if the interface description drifts. |
| A new refusal code | `python3 scripts/gen-refusal-codes.py`. CI fails if the page drifts. |
| An audit, or the first Kani run | "What is missing" in the README, [evidence/README.md](evidence/README.md), [THREAT_MODEL.md](../THREAT_MODEL.md) |

## Pictures

The four README pictures come from [`docs/assets/build.py`](assets/build.py). Change the words or shapes there, never in
the `.svg` files, and write both the light and the dark versions with one command.

```bash
python3 docs/assets/build.py
```

They carry no version, date or test count on purpose. Change the alt text in the README when a picture changes its
meaning. Screenshots must come from the running app, and their caption says which engine and network they show.

## Before merging

```bash
python3 scripts/count-tests.py --check README.md
python3 scripts/check-requirements.py REQUIREMENTS.md
python3 scripts/gen-refusal-codes.py --check
python3 docs/assets/build.py --check
```

The first three also run in CI. Then look at the page on GitHub in light and dark mode, and read it once as someone who
has never seen the project. Three questions help.

- Does it claim anything that has only run in tests, on one machine or in development mode, without saying so?
- Do "Where it stands" and "What is missing" still agree with each other?
- Does a status line say when something was true, if it may stop being true?
