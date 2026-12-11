# wts-oracle

Differential test helpers against the stock game; no stock code or stored stock values in this repo.
- Live emulator: `Oracle::for_test(case)` then `run(case, rows)` (see `src/lib.rs`).
- Stored tables: `check_table("<spec>", "<rule>", |row| vec![("col", ours)], tolerance)` reads `<spec>/<rule>.tsv` (header row, numeric rows).
- Tables live in `WTS_ORACLE_TABLES` (default `A:/dev/wts-re/oracle/tables`); inputs are read with `row.get("col")` / `row.int("col")`, returned pairs name the output columns to compare.
- Missing table: prints `SKIP`, returns false, passes (`WTS_ORACLE_REQUIRED=1` fails); mismatches print the first 10 rows with all inputs, then panic.
- `just parity` counts a call with literal spec and rule strings as a test of that rule; example: `tests/table_pay.rs`.
