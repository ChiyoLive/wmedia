# Contributing to wmedia

English | [简体中文](CONTRIBUTING.zh.md)

We use [GitHub Flow](https://docs.github.com/en/get-started/using-github/github-flow). Keep each pull request focused on one change. For a new public API, codec, dependency or architectural change, open an issue first and explain the use case and trade-offs. Bug reports should include a minimal reproducer, expected and actual results, OS, CPU and Rust version. Share only media you have permission to distribute.

## Start a branch in your fork

1. [Fork wmedia](https://github.com/ChiyoLive/wmedia/fork). In your fork's **Actions** tab, enable workflows before pushing. Existing forks should fetch the latest upstream workflow files.
2. Clone your fork. Replace `YOUR-ACCOUNT` and choose a short descriptive branch name.

```sh
git clone https://github.com/YOUR-ACCOUNT/wmedia.git
cd wmedia
git remote add upstream https://github.com/ChiyoLive/wmedia.git
git fetch upstream
git switch --no-track -c fix/cropped-luma upstream/main
```

3. Make the change, add a regression test and review the diff. Commit related changes together.

## Check your work

Use stable Rust with rustfmt and Clippy. Run these commands from the repository root.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --all-features --locked --release
```

For codec changes, install the external FFmpeg and x264 executables and run the interoperability tests. For DSP changes, exercise the benchmark harness.

```sh
cargo test --locked --release --all-features -p wmedia_h264_enc -p wmedia_format -- --include-ignored
cargo bench --locked -p wmedia_dsp --bench h264 -- --test
```

- Keep a scalar reference for SIMD. Add randomized bit-exact comparisons, including edges, cropped blocks and unusual strides. Document the safety invariants of every `unsafe` block.
- For performance changes, report measured before/after results with the CPU, inputs, build options, thread count and settings. Include bitstream or reconstruction comparisons, or quality and bitrate changes when coding decisions change. A benchmark smoke test alone cannot establish a speedup. See the [benchmark guide](crates/wmedia_bench/README.md).
- Follow the [clean-room policy](DESIGN.md#2-license-and-intellectual-property-constraints). Use public specifications, papers and compatible sources. Do not read or port GPL/LGPL implementations such as FFmpeg or x264. Use their executables only for external comparisons. Check new dependencies with both `cargo deny check licenses` and `cargo deny --config deny-dev.toml check licenses`.
- Review every line yourself, including AI-assisted changes. Submit only code you can explain, maintain and trace to permitted sources. The [project's Apache-2.0 contribution terms](README.md#license-and-intellectual-property) apply.

## Run CI and open a pull request

```sh
git push -u origin HEAD
git rev-parse HEAD
```

Every push to a branch other than `main` in your fork starts the **Rust** workflow there. Check the Windows, macOS, portable and H.264 jobs under **Actions**. If you enabled Actions after pushing, push the next commit or create a fresh branch at the same commit and use that branch for the PR.

Open a PR from your fork's branch to `ChiyoLive/wmedia:main`. Drafts are welcome while checks run. Before requesting review, include the full head commit SHA and a link to the successful run in your fork. Describe the change, verification and any limitations. A screenshot alone does not identify the tested revision.

Push review fixes to the same branch and refresh the SHA and run link after every push. If integration with newer upstream changes needs testing, merge `upstream/main` into your branch and push again. The fork tests the branch tip. Upstream tests the integrated result on pushes to `main`.

## Review and merge

The proposed [main branch rules](.github/rulesets/main.json) require a PR, one approval from another maintainer with write access, and resolution of all review threads. Changes to the reviewed diff dismiss earlier approvals. Direct pushes, force pushes and deletion are blocked when the rules are active. The checked-in draft is disabled and does not configure GitHub by itself.

Before approving, verify the run belongs to the source fork, matches the current PR head and ran all four jobs successfully. Compare the workflow and test changes with upstream. A contributor controls their fork's workflow, so a green run is supporting evidence. Independently reproduce sensitive changes, especially CI, unsafe code and dependency changes, in an isolated environment without credentials. Hold the merge if evidence is missing or incomplete.

Maintainers merge through GitHub after review. Check the upstream `main` run and promptly fix or revert regressions. Contributors can then delete their topic branch.
