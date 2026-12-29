# Random page test

Presses TidyDrive's pages at random in Chrome and checks the rules in `spec.ts` after every press.
It finds what nobody thought to test; it does not replace `./test.sh`. Uses
[Bombadil](https://github.com/antithesishq/bombadil) (MIT). No AI runs in it.

```sh
(cd uitest && npm ci --ignore-scripts)     # once
cargo build --release
python3 uitest/run.py                      # 5 minutes, four window sizes side by side
```

It starts its own servers with made-up files and takes no address, so it cannot meet your files.
A run is random: one good run is not proof, and a fault can need several runs to show.
When a rule breaks, the recording stays in `target/uitest/`, and the last line says how to open it.

Add a rule when a fault is found by hand: first see it break on the old version, then mend.
Not covered yet: family logins, drives, Windows shares, uploads.
