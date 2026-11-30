# EdgeTerm 项目说明

## 项目结构

- EdgeTerm 是 Tauri 2 桌面应用：前端使用 React、TypeScript、Vite 和 Zustand，原生后端使用 Rust。
- `src/main.tsx` 创建 React 根节点并挂载 `src/App.tsx`；`src/store.ts` 管理客户端状态与本地设置；`src/api.ts` 封装 Tauri IPC；`src/types.ts` 保存与 Rust IPC 对应的前端数据类型。
- `src/components/` 放置界面组件与对话框，`src/components/panels/` 放置 Session、Filer、Sender 面板。可复用的前端逻辑及其测试通常放在 `src/` 下。
- `src-tauri/src/lib.rs` 注册和初始化 Tauri 应用；`src-tauri/src/commands.rs` 实现 IPC 命令；`src-tauri/src/session/` 包含各协议会话实现；`src-tauri/src/model.rs` 定义 Rust 数据模型。

## 常用命令

- 安装与 CI 一致的前端依赖：`npm ci`（依赖锁文件为 `package-lock.json`）。
- 开发前端：`bun run dev`；运行桌面应用：`bun run tauri:dev`。
- 前端生产构建和类型检查：`bun run build`（执行 `tsc && vite build`）；单独类型检查：`bun run typecheck`。
- 前端测试：`bun run test`（Vitest，测试文件位于 `src/**/*.test.ts`）。
- Rust 检查与测试：`cargo check --manifest-path src-tauri/Cargo.toml`；`cargo test --manifest-path src-tauri/Cargo.toml`。
- Windows x64 本地 NSIS 安装包：`bun run tauri:build:nsis`；它关闭 updater 签名产物生成，不需要 updater 私钥。安装程序位于 `src-tauri/target/release/bundle/nsis/EdgeTerm_<版本>_x64-setup.exe`；该命令不生成发布工作流创建的 `EdgeTerm_<版本>_x64-portable.zip`。
- 正式发布通过 GitHub Actions 的 `release.yml` 工作流；需要配置 `TAURI_SIGNING_PRIVATE_KEY` 和 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`。这是 Tauri updater 更新签名，与 Windows Authenticode 签名或 macOS 公证不同；不要把签名密钥写入仓库。
  发布前用 `npm run version:set -- <major.minor.patch>` 同步 `package.json` 与 `src-tauri/Cargo.toml` 版本。
- `bun run tauri:build:nsis`：仅用于明确要求的本地 Windows x64 NSIS 单包；产物位于 `src-tauri/target/release/bundle/nsis/`，不包含发布流程生成的 portable ZIP。
- 统一发布打包使用 GitHub Actions 的 `.github/workflows/release.yml`。先运行 `npm run version:set -- <major.minor.patch>` 同步版本，再推送 `v<version>` 标签或手动触发 `workflow_dispatch`；工作流会创建或复用对应 Draft，失败后可重跑。
- `release.yml` 构建 Linux x64/ARM64（AppImage、deb、rpm）、Windows x64（NSIS、portable ZIP/EXE）及 macOS Apple Silicon（app、dmg）；验证更新签名和发布资产后自动将 Release 发布为 Latest。
- 发布前需配置 GitHub repository secrets `TAURI_SIGNING_PRIVATE_KEY` 和 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`；不要提交密钥。它们用于 Tauri updater 签名，不等同于 Authenticode 签名或 macOS 公证。

## 修改约定

- TypeScript 使用严格检查，并启用了未使用局部变量、未使用参数和 switch 穿透检查；保持现有类型，不用宽泛类型掩盖 IPC 或状态错误。
- 添加或修改 Tauri IPC 时，保持 `src/api.ts`、前端 `src/types.ts`、`src-tauri/src/commands.rs` 和 Rust 数据模型的命令名、参数及返回结构一致。
- 用户可见界面文案使用 `useT()` / `src/i18n.ts` 的英文源键与简体中文映射；新增或修改文案时同时更新词典，保留英文回退行为。
- 复用相邻组件和模块的既有模式；前端测试与对应实现放在 `src/`，Rust 测试放在 `src-tauri/src/tests.rs` 或被测模块附近。
- 保持跨平台逻辑正确。仅限平台的 Rust API 使用项目已有的 `cfg` 条件；前端涉及 Tauri 原生 API 的界面应通过 Tauri 运行时验证，普通浏览器预览不提供原生 IPC。
- 不要手动编辑生成目录 `dist/`、`src-tauri/target/` 或 `src-tauri/gen/schemas/`。

## 验证

- 前端改动至少运行 `bun run build`；状态、协议或 IPC 改动同时运行受影响的 Vitest 测试，Rust 改动运行相关 Cargo 检查或测试。
- 打包改动使用对应平台的 Tauri bundle 命令。未配置 updater 私钥时，NSIS 安装包可能已生成，但 Tauri 会因无法生成 updater 签名文件而以错误退出；发布构建必须提供签名密钥。
- `package.json` 未定义独立 lint 或格式化脚本；保持周边文件的格式与命名风格。
- 统一打包以 `.github/workflows/release.yml` 完整 CI 成功为准：全平台构建、updater 签名及发布资产校验通过后，工作流会将 Release 发布为 Latest。
