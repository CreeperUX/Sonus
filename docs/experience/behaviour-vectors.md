# 行为测试数据

[`behaviour-vectors.json`](behaviour-vectors.json) 是[标准体验](README.md)里**不需要界面就能算**的规则，写成数据：什么时候算播放一次（T10）、自动音质升降（S2）、响度增益和回放增益（S3）、音质标记（S5）、时长、数目和问候语（W8、N6）、高解析度和很久没听（N7）、歌词（L8）。四个客户端各有一个测试，拿自己的代码把它全部跑一遍。

| 客户端 | 测试 |
|---|---|
| 网页 | `web/test/behaviour-vectors.test.mjs`（T10、S2 和回放增益用真的播放器跑，浏览器是假的） |
| Windows | `tests/Sonus.Core.Tests/BehaviourVectorsTests.cs` |
| 安卓 | `android/core/src/test/…/BehaviourVectorsTest.kt` |
| macOS | `apple/Tests/SonusCoreTests/BehaviourVectorsTests.swift`，在 `SonusMac` 里的几条在 `SonusMacTests` 的同名文件 |

## 加一条

1. 找到那一段（`sections`），`what` 写着每个字段的意思；在 `cases` 里加一行，`name` 在这一段里不能重复。
2. 值照 `README.md` 来；它没写的，照各端都一样的做法；各端也不一样，先去 `README.md` 里定下来。**不要照某个客户端现在的结果抄。**
3. 跑四个测试。哪个端不对，就改那个端；一时改不了，记进它的已知差异。
4. 新的规则加新的一段，写上 `rule` 和 `what`。至少有一个端能用代码算出来才放进来：最佳结果（L3）现在各端都写在界面里，所以还没有。

## 各端的测试必须做到

- **每一段**要么跑，要么写明「够不着」和代码在哪里；数据里多了一段而测试不知道，测试就失败。
- 做得不一样的，按「段/名字」列进**已知差异**，写明原因。没列的错了，失败；**列了的变对了，也失败**，要把它从表里划掉。所以这张表只会变短，不能拿来放新毛病。
- 够不着的代码不为测试改成公开的；以后把规则从界面或播放器里拆出来时，再让测试接上。S2 数「降了几档」的那一半，现在只有网页跑得到，其他端只核对「降了几档时是什么音质」。
