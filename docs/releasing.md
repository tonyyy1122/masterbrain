# 發布新版 / Publishing a version

寫給發布 masterbrain 的人。For the person who publishes masterbrain.

## 第一次 / Once

1. 在筆電打開發布用的頁面（見下面），展開**發布鑰匙**，按**做兩把發布鑰匙**。
2. 第一把存進密碼管理器，第二把放在別的地方，例如印出來。照畫面貼回來確認。
3. 把畫面最後的兩行（公開的那一半）寫進 `release-keys.txt`，合併到 main。

鑰匙不要放進這個儲存庫、GitHub 的 secrets，也不要貼到任何對話裡。

The two public lines go into `release-keys.txt`. The keys themselves never go into this repository, into GitHub's secrets, or into any chat.

## 發布用的頁面 / The publishing page

一般頁面上看不到任何發布用的東西。要用這個命令打開另一個頁面：

- **Windows：** 按 Windows 鍵 + R，貼上這一行，按 Enter。

  ```
  %LOCALAPPDATA%\masterbrain\bin\masterbrain.exe publish
  ```

- **Mac：** 在終端機貼上這一行，按 Enter。

  ```
  /Applications/masterbrain.app/Contents/MacOS/masterbrain publish
  ```

別人知道這個命令也沒關係：沒有鑰匙就簽不了。

The usual page shows nothing about publishing. `masterbrain publish` opens another page for it. Knowing the command helps nobody without a key.

## 每次 / Each time

1. 改 `Cargo.toml` 的版本號，寫好 `packaging/changes.zh.txt` 和 `packaging/changes.en.txt`，合併到 main。
2. 在自己的 Mac 上測：跟 Claude 說「用 masterbrain 測 masterbrain」，或在終端機到專案資料夾執行 `masterbrain run`。通過了再往下做。那台 Mac 要先允許它編譯和測試，並裝好 Node.js；[Rust](https://rustup.rs) 用 `masterbrain run --task mac-tools` 裝。第一次測試時，Mac 會問能不能使用區域網路，按**允許**。測到一半會跳出「masterbrain did not open」的視窗，幾秒後自己關掉，那是測試的一部分。
3. 在 GitHub 的 **Actions** 選 **release**，按 **Run workflow**。它會測試、編譯，做出一個只有你看得到的草稿。
4. 在 **Releases** 打開草稿，看過再按 **Publish release**。從這一步起才公開。
5. 在筆電打開發布用的頁面，它會顯示新版在等簽名。核對碼要和第 3 步畫面最後寫的一樣。貼上第一把鑰匙，按**簽名**，再按**全部更新**。
6. 要讓別人也能自動更新，把頁面寫的那個 `release.signed.json` 加到同一個 Release。

Before the draft, `masterbrain run` in this folder sends the code to your own Mac and tests it there. That Mac has to be allowed to build and test, and needs Node.js; `masterbrain run --task mac-tools` gets [Rust](https://rustup.rs). The first time, the Mac asks whether the local network may be used: press **Allow**. A window that says “masterbrain did not open” is part of the test and goes away after a few seconds. Pull requests do not wait for GitHub's Macs; those run once the change is on main.

Nothing is public before **Publish release**, and no computer takes a version before it is signed.

## 出了問題 / When something goes wrong

- **發布了壞版本：** 先按**停止更新**，再發一個版本號更大的修好的版本。不能換回舊的版本號。
- **第一把鑰匙不見或被偷：** 做兩把新的，把公開的兩行換進 `release-keys.txt`，用**備用鑰匙**簽這個新版。之後舊鑰匙就沒用了。被偷的話要盡快，在那之前不要同意不是你發布的版本。
- **兩把都不見：** 每台電腦要再手動裝一次帶新鑰匙的版本。

A lost or stolen key is replaced by a version that holds two new ones and is signed with the spare. If both are gone, every computer needs one more install by hand.

## 給寫程式的人 / For whoever changes the code

- 新版要能和前一版的主機、電腦互通，因為它們會混用一陣子。真的做不到時，先發一個兩邊都懂的版本，再把 `packaging/oldest.txt` 提高到它。
- `app/state.json`、`release.json` 和 `Wanted` 會被舊版讀到：只能加欄位，不能改掉或拿掉。
- 設定檔要讓前一版也讀得懂，不然換回舊版會打不開。

A new version has to work with the one before it. If it cannot, publish one in between that knows both, and raise `packaging/oldest.txt` to it. Older versions read `app/state.json`, `release.json` and `Wanted`: add fields, never change them.
