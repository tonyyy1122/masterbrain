# Contributing

[中文](#中文)

The most useful thing right now is a report from someone who tried masterbrain on several real computers, whether it worked or not. [Open an issue](https://github.com/tonyyy1122/masterbrain/issues/new/choose) in English or Chinese.

## Changing the code

For anything larger than a small fix, please open an issue first, so that we agree on the way before you spend time on it.

```
cargo build
cargo test
```

- You need Rust 1.91 or newer. The tests that build real .NET projects are skipped where `dotnet` or MSBuild is missing, and run on GitHub for every pull request.
- Texts that people see are written in Chinese and English side by side, with `t!` in Rust and `T` in `assets/app.js`. If you speak only one of them, write that one and say so.
- When you change what a person does or sees, change the guides in `docs/` too, in both languages if you can.
- A new version has to work together with the one before it. [Publishing](docs/releasing.md) says which files that concerns.
- Changes to pairing, approval, signatures or updates need a test that shows what is refused, and [security](docs/security.en.md) has to stay true.

In the pull request, say what is different for the person using it, and what you did and did not test.

Never put keys, pairing codes, passwords or code that is not yours to share into an issue or a pull request.

By contributing you agree that your work is under the [Apache License 2.0](LICENSE), like the rest.

## 中文

现在最有用的，是有人在真的几台电脑上试过，然后告诉我们结果，成功或卡住都好。请[开一个 issue](https://github.com/tonyyy1122/masterbrain/issues/new/choose)，中文、英文都可以。

### 改程式

比小修正大的改动，请先开一个 issue 讨论做法，免得白花时间。

```
cargo build
cargo test
```

- 需要 Rust 1.91 以上。没装 `dotnet` 或 MSBuild 的电脑，会跳过真的编译 .NET 的测试；每个 pull request 都会在 GitHub 上跑这些测试。
- 使用者看得到的文字，中文和英文写在一起：Rust 用 `t!`，`assets/app.js` 用 `T`。只会一种的话，写那一种，再说明一下。
- 改了使用者会做或会看到的东西，也请改 `docs/` 里的说明，可以的话两种语言都改。
- 新版要能和前一版一起用。会影响到的文件写在[发布说明](docs/releasing.md)。
- 改到配对、核准、签名或更新时，要有测试证明该挡的有挡住，[安全说明](docs/security.zh.md)也要保持正确。

在 pull request 里写清楚：使用者会感觉到什么不同，你测了什么、没测什么。

不要把钥匙、配对码、密码，或不能公开的程式码放进 issue 或 pull request。

你贡献的内容和其他部分一样，用 [Apache License 2.0](LICENSE) 授权。
