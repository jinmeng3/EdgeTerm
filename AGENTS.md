 # EdgeTerm 项目说明
 
 ## 项目结构
 
 - EdgeTerm 是使用 Rust、eframe/egui 和 egui_xterm 构建的原生桌面应用；仓库没有 React、Vite、Zustand 或 Tauri 前端/运行时。
 - `src-tauri/Cargo.toml` 是应用 crate；`src-tauri/src/main.rs` 启动 `edgeterm_lib::native_app::run()`，`src-tauri/src/lib.rs` 声明原生应用模块及单元测试。
 - `src-tauri/src/native_app.rs` 负责 eframe/egui 应用界面；`native_*` 模块实现设置、会话、文件管理器、发送器、更新等界面和服务；`session/` 包含本地、SSH、FTP、Telnet、串口及传输实现；`model.rs`、`store.rs`、`ssh_config.rs` 管理模型、持久化状态和 SSH 配置。
 - `src-tauri/src/bin/portable_update_helper.rs` 是 Windows portable 更新辅助程序；`native_update.rs` 和 `portable_signature.rs` 实现原生更新与签名校验。
 - `src-tauri/Packager.toml` 配置 cargo-packager 的原生安装包；RPM 另由 `src-tauri/generate-rpm.toml` 和 cargo-generate-rpm 生成。
 
 ## 常用命令
 
 - `npm run build`：执行 `cargo build --locked --release --manifest-path src-tauri/Cargo.toml`，构建原生 Rust 发布版本。
 - `cargo run --manifest-path src-tauri/Cargo.toml`：运行原生桌面应用；`cargo check --manifest-path src-tauri/Cargo.toml`：检查 Rust crate；`cargo test --manifest-path src-tauri/Cargo.toml`：运行 Rust 测试。
 - 原生打包需安装 cargo-packager。在 `src-tauri/` 中执行 `cargo packager --release --config Packager.toml --formats nsis`（按目标平台替换格式）；发布工作流使用同一配置。支持格式见 `src-tauri/Packager.toml`。
 - RPM 是独立打包步骤，不属于 cargo-packager 的格式列表：在 `src-tauri/` 执行 `cargo generate-rpm --metadata-overwrite=generate-rpm.toml`。发布工作流分别为 Linux x64 和 ARM64 生成 RPM、deb 与 AppImage。
 - Windows x64 发布还生成 portable ZIP 和单文件 portable EXE。ZIP 包含 `EdgeTerm.exe`、更新辅助程序、说明文件及 `data/` 目录；ZIP 和安装包等发布资产使用 updater 签名。工作流读取仓库 secrets `TAURI_SIGNING_PRIVATE_KEY` 与 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`（保留的密钥名称），由 `scripts/portable-signature-verifier` 进行签名及校验；这不是 Windows Authenticode 签名。
 - 发布版本使用 `npm run version:set -- <major.minor.patch>` 同步 `package.json`、`package-lock.json`、`src-tauri/Cargo.toml` 和 `src-tauri/Cargo.lock` 中的应用版本。推送匹配的 `v<version>` 标签或手动触发 `.github/workflows/release.yml`；工作流要求上述 updater secrets，并创建或复用 Draft Release。
 
 ## 修改约定
 
 - 保持 Rust 类型明确并复用相邻模块的既有模式；将模块职责放在对应的 `src-tauri/src/` 文件或 `session/` 子模块中。
 - 保持跨平台逻辑正确。仅适用于特定操作系统的 Rust API 使用恰当的 `#[cfg(...)]` 条件；遵循现有 Windows、macOS、Linux 和 Unix 条件编译模式。
 - Rust 单元测试放在 `src-tauri/src/tests.rs`、被测模块或 `session/` 中相邻的测试模块。
 - 不要手动编辑生成的构建目录 `src-tauri/target/` 或 `scripts/portable-signature-verifier/target/`。
 
 ## 验证
 
 - Rust 改动运行针对 crate 的 `cargo check --manifest-path src-tauri/Cargo.toml` 和相关 `cargo test --manifest-path src-tauri/Cargo.toml`；应用发布构建使用 `npm run build`。
 - 打包改动使用适用平台的 cargo-packager 格式；RPM 使用独立的 cargo-generate-rpm 步骤。完整发布以 `.github/workflows/release.yml` 成功为准，包括 Windows x64 portable 资产签名及更新签名校验。
 - `package.json` 仅定义 `build` 和 `version:set` 脚本；没有独立 lint 或格式化脚本。保持周边 Rust 文件的格式与命名风格。
