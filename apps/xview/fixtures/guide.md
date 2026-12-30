---
title: Field guide
---

# Field guide to *Markdown*

A paragraph with **bold**, *italic*, ***both***, ~~struck~~ and `inline code`, plus a
[link to the tables](#tables-and-code), a [second page](markdown/second%20page.md#details), the
[survey](field.pdf) and a plain address: https://example.org/a_b_c.

![A color chart](chart.png) ![A small chart](chart.jpg)

[![On the web](https://example.org/badge.svg)](https://example.org) ![Missing](missing.png)

## Lists

- First item
- Second item
  - Nested item with enough words to wrap onto another line when the window is narrow, so that the text lines up under itself
    1. Numbered
    2. Again
- [x] A finished task
- [ ] An open task

3. Starts at three

   A second paragraph in the same item.

   > A quote inside a list item.

4. Four

> A quote has a line beside it.
>
> > And one inside it.

> [!WARNING]
> Alerts have a name and a color.

## Tables and code

| Sample | Count | Note |
|:-------|------:|:----:|
| Granite | 12 | **hard** |
| Chalk | 1,204 | soft, and with a note that is long enough to wrap in its column |
| Ünïcode 日本語 | 3 | `code` |

```rust
/// Says hello.
fn main() {
    let name = "world"; // a comment
    println!("Hello, {name}!");
}
```

    plain code, a very long line that is wider than the column so that it has to scroll sideways instead of being cut off at the edge

### HTML

<p align="center">
  <img src="chart.png" width="120" alt="Small"><br>
  Centered <b>HTML</b> &amp; entities<br/>on two lines
</p>

<details>
<summary>More</summary>

Text inside, with <kbd>Ctrl</kbd>+<kbd>F</kbd> and a footnote.[^note]

</details>

---

Unsafe links do nothing: [root](/etc/passwd), [script](javascript:alert(1)).

[^note]: The footnote's text.
