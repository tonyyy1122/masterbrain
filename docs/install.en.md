# Installing masterbrain

## Before you start

- Choose the **host**: a Windows PC or Mac that stays on and does not fall asleep, at home or at the office.
- On computers that will build, install the build tools you normally use: the .NET SDK, or Visual Studio (or its Build Tools) for .NET Framework.
- On computers that will test, make a copy of a VM in VMware just for testing, with VMware Tools, a Windows user made for testing, and a clean snapshot.

## 1. Install it on every computer

**Windows.** Copy `masterbrain.exe` over and double-click it. The trial version is not signed, so Windows may show a warning; if the file is one you fetched yourself, press **More info**, then **Run anyway**. A page opens in your browser.

**Mac.** Unpack `masterbrain-mac.zip`, move masterbrain to **Applications** and open it there. The trial version is not registered with Apple, so the first time it is blocked: in **System Settings**, **Privacy & Security**, press **Open Anyway**.

Open the program again whenever you want the page back.

## 2. Set up the host

On the host's page, press **Make it the host**.

## 3. Add the other computers

1. On the host's page, press **Add a computer** and copy the code.
2. On the new computer's page, under **Join a host**, paste the code and press **Join**.
3. Both show the same number. Compare it on the host and press **Same number, agree**.

Add the laptop you carry first, with **Agree, as an owner device**. From then on you can add computers from the laptop, with nobody at the host.

Computers know each other by key and not by network address, so they reconnect by themselves after moving.

## 4. Choose what each computer may do

On each computer's own page, look at **What was found** and tick the work it may do. Whatever is not ticked is never sent to it.

For VMware tests, press **Mark for testing** next to a VM. Testing reverts it to the snapshot and loses everything since, so never pick a VM you work in.

## 5. Add a project

On the computer that holds the code, paste the folder's path under **Add a project** and press **Look at this folder**. masterbrain recognises .NET projects and proposes settings; look them over and press **Add**.

Before the first run, the host's or an owner device's page lists the exact commands and waits for your approval.

## 6. Connect Claude

- **Claude Desktop:** press **Connect Claude Desktop** on the page and then **Install** in Claude. In a chat, say “build my-erp with masterbrain”.
- **Claude Code:** press **Connect Claude Code** and open it again. The Code tab in the desktop app uses this one too.
- **ChatGPT desktop or Codex:** in **Settings**, **MCP servers**, add a STDIO server with the full path of masterbrain as the command and `mcp` as its argument.

## Relays

When two networks cannot connect directly, encrypted traffic goes through a relay. iroh's free public relays are used unless you change it; they are meant for trying things out.

Before relying on it for daily work, run your own: `iroh-relay`, from the iroh project, on a small server with a public address and a domain name. Enter its address as the **relay address** on each computer's page, the host first; computers added later take it over.

## Removing it

Untick **Start when you sign in**, press **Quit masterbrain**, and delete the program and its folder: `%LOCALAPPDATA%\masterbrain` on Windows, `~/Library/Application Support/masterbrain` on a Mac.
