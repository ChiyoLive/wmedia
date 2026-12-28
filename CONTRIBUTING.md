# Contributing to wmedia

English | [简体中文](CONTRIBUTING.zh.md)

We use [GitHub Flow](https://docs.github.com/en/get-started/using-github/github-flow). Keep each pull request focused on one change. For a new public API, codec, dependency or architectural change, open an issue first and explain the use case and trade-offs. Bug reports should include a minimal reproducer, expected and actual results, OS, CPU and Rust version. Share only media you have permission to distribute.

## Start a branch in your fork

1. [Fork wmedia](https://github.com/ChiyoLive/wmedia/fork). In your fork's **Actions** tab, enable workflows before pushing. The **Rust** workflow is disabled in the main repository, so check that yours is enabled. Existing forks should fetch the latest upstream workflow files.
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

[rust-toolchain.toml](rust-toolchain.toml) pins the minor version of Rust, so a new release cannot break a change that did not touch it. rustup reads the file and installs what is missing. CI takes the latest patch release. Run `rustup update` to get it too. It does not limit projects that depend on wmedia. Run these commands from the repository root.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --all-features --locked --release
```

For codec changes, install the external FFmpeg and x264 executables and run the interoperability tests. For DSP changes, exercise the benchmark harness.

```sh
cargo test --locked --release --all-features -p wmedia_h264_enc -p wmedia_format -p wmedia_audio -- --include-ignored
cargo bench --locked -p wmedia_dsp --all-features --bench h264 --bench vpx -- --test
```

- Upgrade Rust in its own pull request, when we need a new feature or a fix, or before a release. Change the version only in `rust-toolchain.toml` and fix what the new Clippy finds. Repeat all checks and take new speed records, because the compiler changes the speed.
- Follow the [DSP policy](DESIGN.md#dsp-policy-for-every-package). Use `fearless_simd` for the base without a second scalar backend. Local scalar code is fine for tails, small inputs, boundaries and sequential work. Test the base and fallback independently. Require bit-exact specializations on random inputs, edges, cropped blocks and unusual strides. Report their time relative to the base. Document the safety invariants of every `unsafe` block.
- For performance changes, report measured before/after results with the CPU, inputs, build options, thread count and settings. Include bitstream or reconstruction comparisons, or quality and bitrate changes when coding decisions change. A benchmark smoke test alone cannot establish a speedup. See the [benchmark guide](crates/wmedia_bench/README.md).
- A new codec or container gets [a feature of its own](DESIGN.md#features), an entry in the [table](crates/wmedia/README.md#features) and one in the [feature test](crates/wmedia/tests/features.rs). After changing features, run `cargo test --locked -p wmedia --test features -- --include-ignored`. It needs `rustup target add x86_64-pc-windows-msvc`.
- A new codec, muxer, converter or backend comes with its track in `wmedia_bench`: inputs, a correctness check, speed and resource use next to a reference. Microbenchmarks of single functions belong in `wmedia_dsp`. When you change a command or file format of the harness, replace the old one and note it in the [changelog](crates/wmedia_bench/CHANGELOG.md).
- Follow the [clean-room policy](DESIGN.md#2-license-and-intellectual-property-constraints). Use public specifications, papers and compatible sources. Do not read or port GPL/LGPL implementations such as FFmpeg or x264. Use their executables only for external comparisons. Check new dependencies with both `cargo deny check licenses` and `cargo deny --config deny-dev.toml check licenses`.
- Review every line yourself, including AI-assisted changes. Submit only code you can explain, maintain and trace to permitted sources. The [project's Apache-2.0 contribution terms](README.md#license-and-intellectual-property) apply.

## Run CI and open a pull request

```sh
git push -u origin HEAD
git rev-parse HEAD
```

Push a topic branch in your fork to start the **Rust** workflow there. Reserve `main` and `release/v<major>` for integration. Check the Windows, macOS, portable and H.264 jobs under **Actions**. If you enabled Actions after pushing, push the next commit or create a fresh branch at the same commit and use that branch for the PR.

Open a PR from your fork's branch to `ChiyoLive/wmedia:main`. Drafts are welcome while checks run. Before requesting review, include the full head commit SHA and a link to the successful run in your fork. Describe the change, verification and any limitations. A screenshot alone does not identify the tested revision.

Push review fixes to the same branch and refresh the SHA and run link after every push. To test integration with newer changes, fetch upstream, merge the latest target branch into your topic branch and push again. The fork tests the branch tip. Upstream runs **Integrated Rust** on updates to `main` and release branches.

## Review and merge

The [branch rules](.github/rulesets/main.json) require a PR, one approval from another maintainer with write access, and resolution of all review threads. Changes to the reviewed diff dismiss earlier approvals. Direct pushes, force pushes and deletion are blocked for everyone, including administrators.

Before approving, verify the run belongs to the source fork, matches the current PR head and ran all four jobs successfully. Compare the workflow and test changes with upstream. A contributor controls their fork's workflow, so a green run is supporting evidence. Independently reproduce sensitive changes, especially CI, unsafe code and dependency changes, in an isolated environment without credentials. Hold the merge if evidence is missing or incomplete.

Use **Squash and merge** for every PR into `main` or a release branch. Choose a descriptive PR title for the resulting commit. Each PR adds one commit to the target's linear history. Check the upstream run and promptly fix or revert regressions through a PR. Contributors can then delete their topic branch.

We maintain `research/*` branches separately for long-term research. Keep both local and remote research branches during cleanup, even after individual results have been ported to `main`. See the [H.264 research branch plan](crates/wmedia_h264_enc/RESEARCH.md#branch-plan) for an example.

## Release maintenance

Repository administrators create one maintenance branch per major version, such as `release/v1`, from a reviewed, tested `main` commit. For a backport, branch from `upstream/release/v1` in your fork, apply the relevant fix, and open a separate PR against `release/v1`. Link the original PR and follow the same CI and review process.

After the release branch passes CI, an administrator tags the verified commit as `v<major>.<minor>.<patch>`, for example `v1.0.1` on `release/v1`. Verify the exact commit and version before publishing. Version tags cannot be moved or deleted, even by administrators. Publish a new version to correct a release. See the [release rules](.github/rulesets/README.md).
