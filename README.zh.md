# masterbrain

**筆電記憶體不夠，其他電腦卻閒著。**

[English](README.md) · [安裝](docs/install.zh.md) · [安全](docs/security.zh.md) · [參與開發](CONTRIBUTING.md#中文)

[![license](https://img.shields.io/badge/license-Apache--2.0-blue)](LICENSE)

跟 Claude 說一句「用 masterbrain 編譯」，編譯就會在你自己的另一台電腦上跑：開著、裝了需要的工具、記憶體和處理器也夠的那一台。在乾淨的虛擬機裡測試也一樣。筆電就留給編輯器和 AI 對話。

![指揮電腦（你和 Claude 用的那台）把專案和任務交給主機。主機一直開著，會分給有空的工作電腦，也可以自己做，結果再回到指揮電腦。](docs/how-it-works.zh.svg)

> **這是試用版（0.4）。** [在這裡下載](#開始使用)。自動測試在 Windows、Mac 和 Linux 上跑過，但還沒有人在真的幾台電腦和虛擬機上完整用過，請先拿不重要的專案試。

## 怎麼運作

1. **每台電腦裝同一個程式。** 一直開著的那台當**主機**，自己也能幫忙工作。同一個網路裡的電腦會自己找到對方，核對一個數字就加入。你用的那台是**指揮電腦**，其他的是**工作電腦**。不用註冊帳號，也不用改路由器，家裡和辦公室可以連在一起。
2. **決定每台可以做什麼。** 那台允許的話，在指揮電腦上勾選就好，也可以在它自己的頁面勾。預設全部關著。
3. **加入專案。** 會認出 .NET 專案，寫好 `masterbrain.toml` 給你看過。
4. **跟 Claude 說，或用頁面、命令列。** 主機會挑一台有空的。都沒空就排隊，並寫出每台不能接的原因。
5. **核准完整的命令。** 第一次跑之前要核准，內容一改就要重新核准。
6. **拿到結果。** 進度、錯誤和做好的檔案都會回到筆電。編譯和測試都通過後，由你按下合併。

## 它做什麼

- **按記憶體派工：** 每台電腦預設最多用到總記憶體和處理器的 70%，把系統、其他程式和開著的虛擬機都算進去。
- **分配顯示卡：** 3D 算圖寫明要多少顯示記憶體，就派給 NVIDIA 顯示卡有空位的電腦。一張卡一次只做一件工作。
- **懂 .NET：** `dotnet` 和舊版 .NET Framework 用的 MSBuild 都可以。只能在 Windows 編譯的專案不會派給 Mac。
- **在乾淨的虛擬機裡測試：** 還原 VMware 或 Hyper-V 的快照、放進檔案、執行、截圖、關機。只動你標記為「測試用」的虛擬機。
- **任務互不干擾：** 每個任務一個 git 分支，幾件事可以同時做。合併時有衝突就停下來。
- **直接傳檔案：** 檔案和資料夾從一台直接到另一台，不經過主機。斷了會接著傳，不會蓋掉原有的檔案。
- **打開另一台的畫面：** 用 Windows 內建的遠端桌面，不在同一個網路也可以。要那台自己先開放，還是要輸入它的 Windows 密碼。
- **也能在別的電腦上寫程式碼：** 讓另一台電腦上的 Claude Code 改程式碼，改完接著編譯和測試。
- **只帶手機也能設定主機：** 在主機用 Authenticator 掃碼，回家再把筆電加進來。

## 開始使用

[下載最新版](https://github.com/tonyyy1122/masterbrain/releases/latest)，放到每台電腦：

- **Windows：** `masterbrain.exe`
- **Mac：** `masterbrain-mac.zip`，Intel 和 Apple 晶片都能用
- **Linux（x86-64）：** `masterbrain-linux`，先用 `chmod +x` 讓它可以執行

打開它，瀏覽器就會出現 masterbrain 的頁面。檔案沒有微軟或 Apple 的簽章，所以第一次打開時，Windows 和 macOS 會警告，要按哪裡寫在[安裝說明](docs/install.zh.md)。

接著照安裝說明做：設定主機、加入電腦、加入專案、接上 Claude 桌面版或 Claude Code。裡面也有 ChatGPT 桌面版和 Codex 的接法。

一個任務就是 `masterbrain.toml` 裡的幾行：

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

[範例專案](examples/framework-winforms)裡還有 VMware 測試的寫法。

### 自己編譯

需要 [Rust](https://rustup.rs) 1.91 以上，和系統的 C 編譯器（Windows 是 Visual Studio 的 C++ 建置工具）：

```
git clone https://github.com/tonyyy1122/masterbrain
cd masterbrain
cargo build --release
```

做好的程式是 `target/release/masterbrain`（Windows 是 `masterbrain.exe`）。

## 適合你嗎？

**應該適合：** 你用筆電工作，還有別的電腦閒著，編譯或虛擬機已經沒辦法和 AI 對話同時開。它最熟的是 Windows 和 .NET。

**可能不適合：**

- **你只有一台 Linux 要用：** 直接用 SSH 更簡單。
- **你想把一次編譯拆給很多台：** masterbrain 是把整件工作交給一台電腦。
- **你的顯示卡不是 NVIDIA：** 或是想用好幾張卡一起做一件工作。

## 試用前要知道

- **還沒有經過日常使用的考驗：** VMware 和 Claude Code 開發的測試，用的是代替它們的假程式；Hyper-V 還沒有在裝好 Windows 的虛擬機上試過。真的 `dotnet` 和 MSBuild 編譯，自動測試裡有跑。
- **其他語言要自己寫設定：** `masterbrain.toml` 可以填任何編譯命令，但只有 .NET 會自動認出來，也只有 .NET 在測試裡真的編譯過。
- **顯示卡：** 只用代替 NVIDIA 程式的假程式測過，還沒真的算過圖。
- **虛擬機測試：** 虛擬機裡要是 Windows。
- **沒有簽名：** 第一次打開時，Windows 和 macOS 會警告。
- **按一次更新全部電腦：** 從 0.4 開始支援。Windows 已經從真的下載頁這樣更新過；Mac 只用測試版本演練過。
- **Linux：** 有自動編譯和測試，但安裝說明只寫了 Windows 和 Mac。

## 安全

會在你其他電腦上跑東西的程式，本來就該多看兩眼。重點是：

- **只有配對過的電腦進得來：** 每台有自己的鑰匙。全程加密，經過中繼站也一樣。
- **沒核准過的不會跑：** 核准有簽名，每台電腦動手前自己檢查，不只聽主機說。
- **給 AI 的工具不能核准、配對或合併：** 也沒有一個能在你的電腦上執行任意命令。
- **機密留在原地：** `.env`、金鑰、憑證和資料庫備份預設不傳。

還沒有經過外部安全審查。擋不住的事也寫出來了，正式使用前請先看[安全說明](docs/security.zh.md)。

## 幫助和回饋

在真的電腦上試過了嗎？不管成功還是卡住，都是最有用的消息，請[開一個 issue](https://github.com/tonyyy1122/masterbrain/issues/new/choose)。想改程式，看[參與開發](CONTRIBUTING.md#中文)。發現安全問題，請先看[這裡](SECURITY.md#中文)。

## 授權

[Apache License 2.0](LICENSE)
