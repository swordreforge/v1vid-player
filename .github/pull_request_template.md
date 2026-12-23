## 什么问题

-

## 做了什么

-

## 类型

- [ ] Bug 修复
- [ ] 功能
- [ ] 性能
- [ ] 文档
- [ ] 重构

## 验证

- [ ] `cargo fmt --all --check`
- [ ] `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p v1vid-core -p v1vid-ui`
- [ ] `RUSTDOCFLAGS="-D warnings" cargo test --workspace --doc`
- [ ] `cargo test --workspace`
- [ ] `cargo check -p v1vid-core --target x86_64-pc-windows-gnu`
- [ ] 依赖变化时检查 `scripts/third-party.py --check` / `cargo deny check` / `cargo machete --skip vendor`

## 兼容性 / 迁移 / 备注

-
