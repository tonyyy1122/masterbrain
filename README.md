# masterbrain

**笔电内存不够，其他电脑却闲着。**

[English](README.en.md) · [安装](docs/install.zh.md) · [安全](docs/security.zh.md) · [参与开发](CONTRIBUTING.md#中文)

[![build](https://github.com/tonyyy1122/masterbrain/actions/workflows/build.yml/badge.svg?branch=main)](https://github.com/tonyyy1122/masterbrain/actions/workflows/build.yml)
[![license](https://img.shields.io/badge/license-Apache--2.0-blue)](LICENSE)

跟 Claude 说一句“用 masterbrain 编译”，编译就会在你自己的另一台电脑上跑：开着、装了需要的工具、内存和处理器也够的那一台。在干净的 VMware 虚拟机里测试也一样。笔电就留给编辑器和 AI 对话。

![你和 Claude 在笔电上把工作交给主机，主机是一台一直开着的电脑。主机挑一台有空的电脑去编译或测试，结果再回到笔电。](docs/how-it-works.zh.svg)

> **这是试用版（0.4）。** 现在还没有做好的下载档，要先[从源码编译](#开始使用)。自动测试在 Windows、Mac 和 Linux 上跑过，但还没有人在真的几台电脑和 VMware 上完整用过，请先拿不重要的项目试。

## 怎么运作

1. **每台电脑装同一个程式。** 一直开着的那台当**主机**，其他电脑用一次性的配对码加入。不用注册账号，也不用改路由器，家里和办公室可以连在一起。
2. **决定每台可以做什么。** 在那台电脑上自己勾选，默认全部关着。
3. **加入项目。** 会认出 .NET 项目，写好 `masterbrain.toml` 给你看过。
4. **跟 Claude 说，或用页面、命令行。** 主机会挑一台有空的。都没空就排队，并写出每台不能接的原因。
5. **核准完整的命令。** 第一次跑之前要核准，内容一改就要重新核准。
6. **拿到结果。** 进度、错误和做好的文件都会回到笔电。编译和测试都通过后，由你按下合并。

## 它做什么

- **按内存派工：** 每台电脑默认最多用到总内存和处理器的 70%，把系统、其他程式和开着的虚拟机都算进去。
- **懂 .NET：** `dotnet` 和旧版 .NET Framework 用的 MSBuild 都可以。只能在 Windows 编译的项目不会派给 Mac。
- **在干净的虚拟机里测试：** 还原 VMware 快照、放进文件、执行、截图、关机。只动你标记为“测试用”的虚拟机。
- **任务互不干扰：** 每个任务一个 git 分支，几件事可以同时做。合并时有冲突就停下来。
- **也能在别的电脑上写代码：** 让另一台电脑上的 Claude Code 改代码，改完接着编译和测试。
- **只带手机也能设定主机：** 在主机用 Authenticator 扫码，回家再把笔电加进来。

## 开始使用

需要 [Rust](https://rustup.rs) 1.91 以上，和系统的 C 编译器（Windows 是 Visual Studio 的 C++ 生成工具）：

```
git clone https://github.com/tonyyy1122/masterbrain
cd masterbrain
cargo build --release
```

做好的程式是 `target/release/masterbrain`（Windows 是 `masterbrain.exe`）。打开它，浏览器就会出现 masterbrain 的页面。每种系统编译一次，再复制到同一种系统的其他电脑。

接着照[安装说明](docs/install.zh.md)做：设定主机、加入电脑、加入项目、接上 Claude 桌面版或 Claude Code。里面也有 ChatGPT 桌面版和 Codex 的接法。

一个任务就是 `masterbrain.toml` 里的几行：

```toml
project = "winforms-demo"
flow = ["build"]

[tasks.build]
kind = "build"
needs = { memory_mb = 2048, cpus = 2, os = "windows" }
outputs = ["bin/Release/**"]
steps = [
  { name = "build", run = ["msbuild", "Demo.sln", "/p:Configuration=Release"] },
]
```

[示例项目](examples/framework-winforms)里还有 VMware 测试的写法。

## 适合你吗？

**应该适合：** 你用笔电工作，还有别的电脑闲着，编译或虚拟机已经没办法和 AI 对话同时开。它最熟的是 Windows 和 .NET。

**可能不适合：**

- **你只有一台 Linux 要用：** 直接用 SSH 更简单。
- **你想把一次编译拆给很多台：** masterbrain 是把整件工作交给一台电脑。
- **你需要 GPU：** 它只看内存和处理器。

## 试用前要知道

- **还没有经过日常使用的考验：** VMware 和 Claude Code 开发的测试，用的是代替它们的假程式。真的 `dotnet` 和 MSBuild 编译，自动测试里有跑。
- **其他语言要自己写设置：** `masterbrain.toml` 可以填任何编译命令，但只有 .NET 会自动认出来，也只有 .NET 在测试里真的编译过。
- **虚拟机测试：** 虚拟机里要是 Windows。
- **没有签名：** 第一次打开时，Windows 和 macOS 会警告。
- **按一次更新全部电脑：** 已经做好并测试过，要等第一个公开版本才能开始用。
- **Linux：** 有自动编译和测试，但安装说明只写了 Windows 和 Mac。

## 安全

会在你其他电脑上跑东西的程式，本来就该多看两眼。重点是：

- **只有配对过的电脑进得来：** 每台有自己的钥匙。全程加密，经过中转点也一样。
- **没核准过的不会跑：** 核准有签名，每台电脑动手前自己检查，不只听主机说。
- **给 AI 的工具不能核准、配对或合并：** 也没有一个能在你的电脑上执行任意命令。
- **机密留在原地：** `.env`、金钥、凭证和数据库备份默认不传。

还没有经过外部安全审查。挡不住的事也写出来了，正式使用前请先看[安全说明](docs/security.zh.md)。

## 帮助和回馈

在真的电脑上试过了吗？不管成功还是卡住，都是最有用的消息，请[开一个 issue](https://github.com/tonyyy1122/masterbrain/issues/new/choose)。想改程式，看[参与开发](CONTRIBUTING.md#中文)。发现安全问题，请先看[这里](SECURITY.md#中文)。

## 授权

[Apache License 2.0](LICENSE)
