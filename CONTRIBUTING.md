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

現在最有用的，是有人在真的幾台電腦上試過，然後告訴我們結果，成功或卡住都好。請[開一個 issue](https://github.com/tonyyy1122/masterbrain/issues/new/choose)，中文、英文都可以。

### 改程式

比小修正大的改動，請先開一個 issue 討論做法，免得白花時間。

```
cargo build
cargo test
```

- 需要 Rust 1.91 以上。沒裝 `dotnet` 或 MSBuild 的電腦，會跳過真的編譯 .NET 的測試；每個 pull request 都會在 GitHub 上跑這些測試。
- 使用者看得到的文字，中文和英文寫在一起：Rust 用 `t!`，`assets/app.js` 用 `T`。只會一種的話，寫那一種，再說明一下。
- 改了使用者會做或會看到的東西，也請改 `docs/` 裡的說明，可以的話兩種語言都改。
- 新版要能和前一版一起用。會影響到的檔案寫在[發布說明](docs/releasing.md)。
- 改到配對、核准、簽名或更新時，要有測試證明該擋的有擋住，[安全說明](docs/security.zh.md)也要保持正確。

在 pull request 裡寫清楚：使用者會感覺到什麼不同，你測了什麼、沒測什麼。

不要把鑰匙、配對碼、密碼，或不能公開的程式碼放進 issue 或 pull request。

你貢獻的內容和其他部分一樣，用 [Apache License 2.0](LICENSE) 授權。
