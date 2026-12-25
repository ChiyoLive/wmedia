# Branch and tag protection

These JSON files describe the active GitHub repository rulesets. Committing a file does not update GitHub. When changing the policy, review the diff, update the corresponding ruleset in GitHub, and compare the effective rules with these files.

| Ruleset | Scope | Policy |
| --- | --- | --- |
| [Branch history and review](main.json) | `main` and `release/v[0-9]*` | Linear history, PRs with Squash and merge only, one approving review, stale approvals dismissed, all threads resolved, no force pushes or deletions |
| [Release branch creation](create-release-branches.json) | `release/v[0-9]*` | Repository administrators can create maintenance branches |
| [Version tag creation](create-version-tags.json) | `v[0-9]*` | Repository administrators can publish version tags |
| [Version tag immutability](immutable-version-tags.json) | `v[0-9]*` | No updates or deletions |

Only the two creation rulesets have a bypass actor, the repository administrator role. The separate review and immutability rules apply to administrators too. Linear history alone permits rebasing, so the pull request rule explicitly allows only `squash`. Existing commits retain their history.

## Release procedure

1. Start a major line such as `release/v1` at an exact, reviewed commit on `main` with passing CI. Use a topic branch and a separate squash PR for each backport.
2. Confirm that **Integrated Rust** passed on the exact release commit. Verify that the commit belongs to the correct release line, and that the version is unused and matches the branch's major number.
3. Publish a version tag such as `v1.0.1`. If a correction is necessary, publish a new version. Do not reuse a version or maintain a moving `v1` alias.

GitHub uses [fnmatch patterns](https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/managing-rulesets/creating-rulesets-for-a-repository#using-fnmatch-syntax). The rules reserve names starting with `v` and a digit, including multi-digit majors and prerelease tags. The wildcard does not cross a slash. Administrators must still check the full version syntax and target commit. These rules protect Git refs and do not lock release notes or downloadable assets.

## CI and review

| Event | In a fork | In ChiyoLive/wmedia |
| --- | --- | --- |
| Topic branch push | [Rust](../workflows/ci.yml) | No run, the workflow is disabled |
| Main or release branch push | No runner jobs | [Integrated Rust](../workflows/integrated.yml) |
| PR event or tag push | No trigger | No trigger |

A workflow file cannot limit its triggers to forks. In ChiyoLive/wmedia every push of a topic branch would therefore create a run that is skipped at once. To avoid that, the **Rust** workflow is disabled there in the Actions settings, which no file records. `gh workflow disable ci.yml -R ChiyoLive/wmedia` does it, and `enable` reverts it. **Integrated Rust** must stay enabled.

Both workflows call the [same checks](../workflows/rust.yml) with read-only repository contents access. Reviewers follow the [contribution guide](../../CONTRIBUTING.md#review-and-merge) to verify the source fork, current SHA, workflow changes and all four job results. The branch rules intentionally omit required status checks because the fork controls its own run and [an absent required workflow can block merging](https://docs.github.com/en/pull-requests/collaborating-with-pull-requests/collaborating-on-repositories-with-code-quality-features/troubleshooting-required-status-checks#handling-skipped-but-required-checks). Review any changes that introduce PR triggers before approving a workflow run.
