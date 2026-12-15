# Proposed protection for main

[main.json](main.json) is a disabled draft. Committing it has no effect on repository settings. The rule targets only `refs/heads/main` and has no bypass actors, including administrators.

## What GitHub enforces after activation

- Require a pull request and one approving review from another person with write access.
- Dismiss stale approvals when the reviewed diff changes. Resolve all review threads before merging.
- Block force pushes and branch deletion. Keep the repository's existing merge methods.

## What reviewers enforce

Follow the [contribution guide](../../CONTRIBUTING.md#review-and-merge). Cross-repository [pull request events go to the base repository](https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows#pull-request-events-for-forked-repositories). The [Rust workflow](../workflows/ci.yml) uses branch pushes instead.

| Event | In a fork | In ChiyoLive/wmedia |
| --- | --- | --- |
| Push to a topic branch | Run all four checks | Skip the runner jobs |
| Push to `main` | Skip the runner jobs | Run all four checks |
| Open or update a PR, push a tag | No trigger | No trigger |

The fork run tests the branch head and uses workflow files under the contributor's control. The ruleset intentionally has no required status checks. [Requiring a workflow that never runs upstream](https://docs.github.com/en/pull-requests/collaborating-with-pull-requests/collaborating-on-repositories-with-code-quality-features/troubleshooting-required-status-checks#handling-skipped-but-required-checks) can block merging. If automatic enforcement becomes necessary, design a trusted check that verifies the source, SHA, workflow and results first.

## Before activation

1. Review and merge the policy and workflow changes. Confirm a normal topic push in a fork runs all four checks, a PR update starts no upstream CI, and a merge runs upstream CI on `main`.
2. Review the repository's [fork workflow approval policy](https://docs.github.com/en/repositories/managing-your-repositorys-settings-and-features/enabling-features-for-your-repository/managing-github-actions-settings-for-a-repository). A PR can introduce or change triggers. Consider requiring approval for all external contributors and inspect workflow changes before approving any run. This setting is separate from branch protection.
3. Review existing rules for conflicts. Import the draft in **Settings → Rules → Rulesets**, verify the target and bypass list, then activate it after maintainer agreement. Confirm the effective rules on `main` and verify that an unapproved PR cannot merge.
