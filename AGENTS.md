# Instructions for coding agents

## Propose first, change files after a clear request

1. Read the relevant documents and code without changing anything.
2. Propose what to change, why, what it costs and what is still open.
3. Wait until the user clearly asks for that change. Then change what was agreed and nothing more.

- A question, an idea or "what do you think?" asks for an opinion. It is not a request to change files, also when you agree with the idea.
- If the user answers a proposal with a correction or another idea, update the proposal and wait again.
- This holds for code, file formats, names, folders, interfaces and documents, and for drafts that are not committed.
- If something unexpected changes the plan during the work, stop and discuss it.
- Pushing, opening a pull request and changing another repository each need their own clear request.

## Read the documents before you propose

Read each document that covers the area from start to end, not only the lines that a search finds. Then check it against the code. If they disagree, or a rule is not written down, tell the user.

| Before you work on | Read |
|---|---|
| Anything | [README.md](README.md), [DESIGN.md](DESIGN.md) and [CONTRIBUTING.md](CONTRIBUTING.md) |
| A crate | Its `README.md` in `crates/<name>/` |
| The H.264 encoder | [RESEARCH.md](crates/wmedia_h264_enc/RESEARCH.md) |
| The benchmark harness | Its [README](crates/wmedia_bench/README.md) and [changelog](crates/wmedia_bench/CHANGELOG.md) |
| Test clips and streams | The [dataset rules](crates/wmedia_bench/datasets/README.md) |
| Speed, quality or measurements | The [research notes](crates/wmedia_bench/research/README.md) and the notes on that topic |

When a change is agreed, update the documents that describe it in the same change. Where a document has a Chinese version, `*.zh.md`, update both.
