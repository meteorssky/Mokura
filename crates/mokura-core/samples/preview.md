---
title: 預覽樣本
tags: [dec05]
---
<!-- DEC-05：預覽一致的樣本集。桌面版與 Web 用同一份，判準寫在 render.rs 的測試與下表。 -->

# 標題一

## 標題二

段落有 **粗體**、*斜體*、~~刪除線~~、`行內程式`。

- 清單
  - 巢狀清單

1. 有序清單

- [ ] 未完成任務
- [x] 已完成任務

> 引用

| 欄甲 | 欄乙 |
| --- | --- |
| 一 | [[目標\|別名]] |

```rust
let wiki = "[[程式碼內不是連結]]";
```

---

[[目標]] 與 [[不存在的筆記]]

[相對筆記](sub/%E5%85%A7.md) [附件](attachments/a.pdf) [章節](#標題二)

![本機圖](attachments/pic.png) ![[圖 2.png]]

![遠端圖](https://tracker.example/pixel.png)

[外部](https://example.com/page) [信](mailto:a@b.c)

[本機程式](file:///c:/windows/system32/calc.exe) [磁碟](C:/x.exe) [腳本](javascript:alert(1)) [逃逸](../../secret.md)

![逃逸圖](../../secret.png)

<script>alert('xss')</script>

<img src="x" onerror="alert(1)">

<img src="https://tracker.example/raw.png">

<a href="javascript:alert(2)" onclick="alert(3)">惡意連結</a>

<iframe src="https://example.com"></iframe>

<style>body { background: url(https://tracker.example/bg.png) }</style>

<map name="m"><area href="relative/page" shape="rect" coords="0,0,9,9"></map>

<form action="https://example.com"><input type="text" name="password"></form>

<div style="background:url(https://tracker.example/s.png)">帶樣式的區塊</div>
