# urpm-golden

Differential harness for comparing `urpm-ng` with the reference tools.

```sh
cargo run -p urpm-golden -- \
  --reference /usr/bin/urpmi \
  --candidate target/release/urpm-ng \
  --sort-lines \
  --artifact-dir /tmp/urpm-diff \
  -- --test --auto-update
```

Options:

- `--reference`, `--candidate` — executables to run;
- `--sort-lines` — sort normalized lines before comparison;
- `--replace FROM=TO` — normalize known differences (binary names, paths);
- `--artifact-dir` — save stdout/stderr and exit codes;
- arguments after `--` are passed to both executables.

Exit code is `0` when normalized stdout, stderr, and exit codes match.
