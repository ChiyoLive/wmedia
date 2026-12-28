# 参与 wmedia 开发

[English](CONTRIBUTING.md) | 简体中文

我们使用 [GitHub Flow](https://docs.github.com/zh/get-started/using-github/github-flow)。每个 PR 聚焦一个改动。新增公共 API、编解码器、依赖或调整架构前，请先开 issue 说明使用场景和取舍。报告问题时，请附最小复现步骤、预期与实际结果、操作系统、CPU 和 Rust 版本。只分享有权分发的媒体素材。

## 在自己的 fork 中创建分支

1. [Fork wmedia](https://github.com/ChiyoLive/wmedia/fork)，在自己仓库的 **Actions** 页面启用工作流。主仓库停用了 **Rust** 工作流，请确认自己的 fork 里它是启用状态。已有 fork 也需要同步上游最新的工作流文件。
2. 克隆自己的 fork。把 `YOUR-ACCOUNT` 换成你的账号，并为分支取一个简短、明确的名字。

```sh
git clone https://github.com/YOUR-ACCOUNT/wmedia.git
cd wmedia
git remote add upstream https://github.com/ChiyoLive/wmedia.git
git fetch upstream
git switch --no-track -c fix/cropped-luma upstream/main
```

3. 完成改动并补充回归测试。提交前检查完整差异，把相关改动放在一起提交。

## 本地验证

[rust-toolchain.toml](rust-toolchain.toml) 固定了 Rust 的次版本，例如 1.100，Rust 发新版时不会影响无关的改动。rustup 会读取这个文件，并自动安装缺少的部分。CI 使用该系列最新的补丁版，本地运行 `rustup update` 即可跟上。它不限制使用 wmedia 的项目。在仓库根目录运行以下命令。

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --all-features --locked --release
```

修改编解码器时，请安装 FFmpeg 和 x264 命令行程序，运行互操作测试。修改 DSP 时，请检查基准程序能否正常执行。

```sh
cargo test --locked --release --all-features -p wmedia_h264_enc -p wmedia_format -p wmedia_audio -- --include-ignored
cargo bench --locked -p wmedia_dsp --all-features --bench h264 --bench vpx -- --test
```

- 升级 Rust 要单独开 PR，只在需要新功能或修复，或者准备发版时进行。版本只在 `rust-toolchain.toml` 里改，新版 Clippy 报的问题一并修好。编译器会影响速度，所以要重跑全部检查，并重新记录速度。
- 按 [DSP 规则](DESIGN.zh.md#所有包统一使用的-dsp-规则)用 `fearless_simd` 写基础实现，不另写整套标量后端。尾部、短输入、边界和串行计算可以使用局部标量代码。用独立测试验证基础实现和回退。特化必须逐位一致，覆盖随机输入、边界、裁剪块和非紧凑行跨度，并报告相对基础实现的耗时。每个 `unsafe` 块都要说明安全前提。
- 性能改动请提供前后实测数据，注明 CPU、输入、构建选项、线程数和参数。附上码流或重建对比。如果改变编码决策，请报告画质与码率变化。基准冒烟测试只能验证程序可以运行。详见[基准指南](crates/wmedia_bench/README.md)。
- 新增编解码器或容器时，要为它设[单独的 feature](DESIGN.zh.md#feature-划分)，并加入[列表](crates/wmedia/README.md#features)和 [feature 测试](crates/wmedia/tests/features.rs)。改动 feature 后请运行 `cargo test --locked -p wmedia --test features -- --include-ignored`，需要先执行 `rustup target add x86_64-pc-windows-msvc`。
- 新增编解码器、封装、转换或硬件后端时，要同时在 `wmedia_bench` 里加上对应的测试项目：输入、正确性检查，以及与参考程序对比的速度和资源占用。单个函数的微基准放在 `wmedia_dsp`。修改测试台的命令或文件格式时，直接替换旧写法，并记入[变更记录](crates/wmedia_bench/CHANGELOG.md)。
- 遵守[净室原则](DESIGN.zh.md#2-许可证与知识产权约束)。使用公开规范、论文和许可证兼容的资料。不得阅读或移植 FFmpeg、x264 等 GPL/LGPL 项目的源码，只能通过外部程序进行对照。新增依赖请运行 `cargo deny check licenses` 和 `cargo deny --config deny-dev.toml check licenses`。
- 请亲自逐行审查改动，包括 AI 辅助生成的部分。只提交你能解释、维护并确认来源合规的代码。贡献适用[项目的 Apache-2.0 授权约定](README.zh.md#许可证与知识产权)。

## 运行 CI 并提交 PR

```sh
git push -u origin HEAD
git rev-parse HEAD
```

推送到自己 fork 的功能分支后，**Rust** 工作流会在该 fork 中运行。请将 `main` 和 `release/v<主版本号>` 留作集成分支。在 **Actions** 页面查看 Windows、macOS、可移植性和 H.264 四组检查。若推送后才启用 Actions，可以推送下一个提交，或从同一提交推送新分支并用它发起 PR。

从自己的分支向 `ChiyoLive/wmedia:main` 提交 PR。检查期间可以先开草稿。请求审查前，附上分支最新提交的完整 SHA 和自己 fork 中成功运行的链接，说明改动、验证方式和已知限制。仅凭截图无法核实测试版本。

根据反馈修改后继续推送到原分支，每次推送都更新 SHA 和运行链接。若需验证与上游新改动的兼容性，请先获取上游更新，将最新的目标分支合入功能分支再推送。fork 测试分支最新提交，上游在 `main` 或发布分支更新后运行 **Integrated Rust** 验证集成结果。

## 审查与合并

按[分支保护规则](.github/rulesets/main.json)，所有改动都要走 PR，至少获得一位其他有写权限的维护者批准，并解决所有审查讨论。改变已审查差异的推送会使原批准失效。包括管理员在内，任何人都不能直接推送、强推或删除受保护分支。

批准前，维护者需核对运行记录来自 PR 的源仓库、提交 SHA 与 PR 最新提交一致、四组任务均实际执行成功，并对照上游检查工作流和测试的改动。贡献者能修改自己 fork 的工作流，绿色结果只能作为审查依据之一。涉及 CI、`unsafe` 或依赖等敏感改动时，应在没有凭据的隔离环境中独立复现。证据缺失或检查不完整时先不合并。

合入 `main` 或发布分支的 PR 统一使用 **Squash and merge**。请用清晰的 PR 标题描述改动，每个 PR 在目标分支的线性历史中只产生一个提交。合并后跟进上游运行结果，出现回归时及时通过 PR 修复或回退。贡献者随后可以删除自己的功能分支。

我们单独维护 `research/*` 分支，用于长期研究。清理分支时请保留本地和远端的研究分支，即使其中的部分成果已经移植到 `main`。具体示例见 [H.264 研究分支计划](crates/wmedia_h264_enc/RESEARCH.zh.md#分支计划)。

## 发布维护

每个主版本维护一条发布分支，例如 `release/v1`。仓库管理员从 `main` 上已审查且通过测试的提交创建该分支。需要回移修复时，请从 `upstream/release/v1` 创建自己的功能分支，应用相关修复，单独向 `release/v1` 提交 PR，关联原 PR，执行相同的 CI 和审查流程。

发布分支通过 CI 后，管理员在已验证的提交上创建 `v<主版本号>.<次版本号>.<修订号>` 标签，例如在 `release/v1` 上创建 `v1.0.1`。发布前请核对提交和版本号。标签创建后，即使管理员也不能移动或删除。如需修正，请发布新版本。详见[发布规则](.github/rulesets/README.md)。
