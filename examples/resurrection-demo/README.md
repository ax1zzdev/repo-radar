# Can a renamed payment method pass review?

With `repo-radar` on PATH, run one command from this directory.

```sh
./run-demo.sh
```

On Windows, run `.\run-demo.ps1` in PowerShell 5.1 or later.
Allow extra time on the first run for the MultilingualE5Small download.
The Python files are indexed as text. You don't need Python.

The store switched to card authorization in [checkout.py](src/checkout.py).
An agent added [settle_at_handoff](src/legacy_billing_fallback.py), which lets
a courier accept banknotes again. Neither file uses the old identifiers.

1. `grep` (PowerShell `Select-String`) should find zero matches for the three retired names.
2. `repo-radar check . --json` should report only the fallback file with
   `"tag":"sem"` and exit 1. The script returns 0 when it observes that result.

Read [the rule](.repo-radar-tombstones.toml) and try changing the threshold.
To see a clean check, move the fallback file out of this directory, run
`repo-radar check .`, then move it back. The rule skips documentation and
scripts so the instructions and the search command don't trigger it.
