# P2. Language servers at work

The spike asked whether Beamarium can build its editor features on Expert and ELP as they ship. It can. Both servers answer every feature M1 needs, except that ELP has no formatter.

## What ran

`driver.exs` starts one server over stdio against a copy of a fixture. It sends `initialize` and `didOpen`, waits for the first diagnostics, asks for hover, completion, definition, references, and document symbols, sends a badly formatted edit and asks for formatting, then sends a broken edit and waits for the error diagnostic. It prints one JSON line with each answer and its time.

```sh
elixir spikes/p2-lsp/driver.exs expert <expert-binary> <copy of fixtures/toy_mix>
elixir spikes/p2-lsp/driver.exs elp <elp-binary> <copy of fixtures/toy_rebar3>
```

The driver edits a file in the project, so point it at a copy.

## Results

The first run's numbers are in `docs/experiments.md` under "Language servers at work". The table below is a second run on 2026-12-08 with the same server versions, Expert 0.2.4 and ELP 1.1.0 built for OTP 29, under Elixir 1.20.5 and OTP 29 on an Apple silicon Mac. Each number is the median of 3 runs, in ms. Expert ran warm, with its engine already built.

| Feature | Expert | ELP | Answer |
|---|---|---|---|
| Spawn to `initialize` reply | 458 | 4.4 | |
| Spawn to first diagnostics | 6,165 | 824 | The warning the driver's first edit causes |
| Hover | 10.2 | 8.5 | The spec and docs of `start_link` |
| Completion | 39.4 | 1.9 | 19 items after `Supervisor.`, 23 after `supervisor:` |
| Definition | 1.3 | 0.4 | The counter module's file |
| References | 1.3 | 16.7 | Every use in the project |
| Document symbols | 1.0 | 0.1 | The module, or its functions |
| Formatting | 1.4 | Not supported | Expert returns 1 edit. ELP answers `unknown request`, code -32601 |
| Edit to error diagnostic | 102 | 1.8 | The missing `]` |

Every feature returned a useful result in all 3 runs, and both servers exited with status 0 after `shutdown` and `exit`.

## What the client must do

- Treat a server as ready when `initialize` replies. Both take documents and requests from then on. Expert's first diagnostics follow about 6 s later.
- Answer server requests. Expert sends `window/workDoneProgress/create` and waits for the reply.
- Offer no formatting for Erlang files.
- Send no initialization options. Neither server needs any.

Expert builds its engine once for each Elixir and ERTS pair, which took 25 s in the first run, and writes `.expert/` into the project.

## Not run

Expert under an Elixir 1.19 pin. Only Elixir 1.20.5 is installed on the test machine. Expert's docs list support up to Elixir 1.19, so this run covers the version the docs leave out and not the one they name.
