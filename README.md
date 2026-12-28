# masterbrain

**Your laptop is out of memory. Your other computers aren't.**

[中文](README.zh.md) · [Install](docs/install.en.md) · [Security](docs/security.en.md) · [Contributing](CONTRIBUTING.md)

[![license](https://img.shields.io/badge/license-Apache--2.0-blue)](LICENSE)

Tell Claude “build this with masterbrain”, and the build runs on another computer you own: one that is on, has the right tools, and has enough free memory and CPU. The same goes for tests in a clean VMware machine. Your laptop stays free for the editor and the AI session.

![The control computer, where you and Claude are, hands projects and tasks to the host, a computer that stays on. The host gives them to a work computer with room or does them itself, and the results come back.](docs/how-it-works.en.svg)

> **Trial version (0.4).** [Download it here](#get-started). The automatic tests run on Windows, Mac and Linux, but nobody has yet used it from end to end on several real computers with VMs. Try it on something unimportant first.

## How it works

1. **Install one program on each computer.** One that stays on is the *host*, and it can do work itself. Computers on the same network find each other, and are in once you have compared a number. The one you sit at is the *control computer*, the others are *work computers*. No account and no router settings, at home, at the office, or both.
2. **Choose what each computer may do.** You tick it on the control computer if that one allows it, or on the computer itself. Everything starts off.
3. **Add a project.** .NET projects are recognised, and a `masterbrain.toml` is proposed for you to look over.
4. **Ask Claude, or use the page or the command line.** The host picks a computer with room. If none has room, the job waits, and you see why for each computer.
5. **Approve the exact commands** the first time they run, and again whenever they change.
6. **Get the results.** Progress, errors and finished files come back to your laptop. Once builds and tests pass, merging is one press, and it is yours to make.

## What it does

- **Goes by memory.** A computer is filled up to 70% of its memory and CPU unless you change it, counting the system, your other programs and running VMs.
- **Shares out graphics cards.** A 3D render says how much graphics memory it needs, and goes to a computer whose NVIDIA card has that much free. Each card does one job at a time.
- **Knows .NET.** Both `dotnet` and the MSBuild that older .NET Framework projects need. A project that only builds on Windows is never sent to a Mac.
- **Tests in a clean VM.** Revert a VMware or Hyper-V VM to its snapshot, copy the build in, run it, take a picture, turn it off. Only VMs you marked for testing are touched.
- **Keeps tasks apart.** Each has its own git branch, so several can go on at once. On a conflict, merging stops.
- **Sends files straight across.** Files and folders go from one computer to another without passing through the host. A broken transfer goes on where it was, and nothing is ever replaced.
- **Opens the screen of another computer.** With the Remote Desktop that comes with Windows, also across networks. That computer has to be opened to it on its own page, and still asks for its Windows password.
- **Can write code elsewhere too.** A Claude Code session on another computer can make the change, which is then built and tested.
- **Can be set up with only a phone.** Scan a code at the host with an authenticator app, and add your laptop later from home.

## Get started

[Download the newest version](https://github.com/tonyyy1122/masterbrain/releases/latest) and put it on each computer:

- **Windows:** `masterbrain.exe`
- **Mac:** `masterbrain-mac.zip`, for both Intel and Apple chips
- **Linux (x86-64):** `masterbrain-linux`. Make it executable first with `chmod +x`.

Open it and its page appears in your browser. The first time, Windows and macOS warn you, because the files carry no Microsoft or Apple signature; the [installation guide](docs/install.en.md) shows where to press.

From there, follow the guide: set up the host, add computers, add a project, connect Claude Desktop or Claude Code. It also covers ChatGPT desktop and Codex.

A task is a few lines of `masterbrain.toml`:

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

The [example project](examples/framework-winforms) also has a VMware test.

### Build it yourself

With [Rust](https://rustup.rs) 1.91 or newer, and the C compiler for your system (on Windows, the Visual Studio C++ build tools):

```
git clone https://github.com/tonyyy1122/masterbrain
cd masterbrain
cargo build --release
```

The finished program is `target/release/masterbrain` (`masterbrain.exe` on Windows).

## Is it for you?

**Probably**, if you work on a laptop, have other computers standing idle, and your builds or VMs no longer fit next to your AI session. Windows and .NET are what it knows best.

**Probably not**, if:

- **you have one Linux machine to run things on.** Plain SSH is simpler.
- **you want one build spread over many computers.** masterbrain sends each job to a single computer as a whole.
- **you need a graphics card that is not from NVIDIA,** or one job spread over several cards.

## What to know before you try it

- **Not proven in daily use.** The VMware and Claude Code session tests use stand-ins for those programs, and no Hyper-V VM with Windows in it has been tried yet. Builds with real `dotnet` and real MSBuild do run in the automatic tests.
- **Other languages are up to you.** `masterbrain.toml` takes any build command, but only .NET is recognised by itself and built for real in the tests.
- **Graphics cards** have been tried with a stand-in for NVIDIA's program only, not yet with a real render.
- **VM tests need Windows inside the VM.**
- **Not signed.** Windows and macOS warn when you first open it.
- **Updating every computer with one press** starts with 0.4, so the next version is the first that can arrive this way. It has been tested with trial versions, but not yet from the real download page.
- **Linux** is built and tested automatically, but the installation guide covers only Windows and Mac.

## Security

A program that runs things on your other computers deserves some suspicion. In short:

- **Only paired computers get in,** each with its own key. Traffic is encrypted from end to end, also when it passes through a relay.
- **Nothing runs that you have not approved.** Approvals are signed, and each computer checks them itself instead of trusting the host.
- **The tools given to the AI cannot approve, pair or merge,** and none of them runs arbitrary commands on your computers.
- **Secrets stay home.** `.env` files, keys, certificates and database backups are not sent unless you say so.

There has been no independent audit. What it does not stop is written down too: please read [security](docs/security.en.md) before you rely on it.

## Help and feedback

Tried it on real computers? That is the most useful thing you can tell us, whether it worked or not: [open an issue](https://github.com/tonyyy1122/masterbrain/issues/new/choose). To change something, see [contributing](CONTRIBUTING.md). For a security problem, see [this first](SECURITY.md).

## Licence

[Apache License 2.0](LICENSE)
