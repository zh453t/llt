//! 终端排版：表格与键值块，按**显示宽度**对齐（中文 / 全角字符占 2 列）。
//!
//! `format!("{:<10}", "北京")` 按字符数补齐，中文会错位，所以这里统一用
//! `unicode-width` 计算宽度。单位（km、分、天）尽量放进表头，单元格里只留数字，
//! 于是「全是数字」的列可以自动右对齐，里程与时间才有可比性。

use unicode_width::UnicodeWidthStr;

use crate::style::{self, Style};

/// 列对齐方式。数字列自动右对齐，其余左对齐；标记列可手工改成居中。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// 单元格：文字 + 样式。样式只在输出流是终端时生效。
pub struct Cell {
    text: String,
    style: Style,
}

impl Cell {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            style: Style::PLAIN,
        }
    }

    /// 带样式的单元格，例如把「非车站」标成灰色。
    pub fn tinted(text: impl Into<String>, style: Style) -> Self {
        Self {
            text: text.into(),
            style,
        }
    }
}

impl From<String> for Cell {
    fn from(text: String) -> Self {
        Self::new(text)
    }
}

impl From<&str> for Cell {
    fn from(text: &str) -> Self {
        Self::new(text)
    }
}

pub struct Table {
    headers: Vec<&'static str>,
    rows: Vec<Vec<Cell>>,
    /// 手工指定的列对齐（`None` 时按内容推断）。
    overrides: Vec<Option<Align>>,
}

impl Table {
    pub fn new(headers: &[&'static str]) -> Self {
        Self {
            headers: headers.to_vec(),
            rows: Vec::new(),
            overrides: vec![None; headers.len()],
        }
    }

    pub fn push(&mut self, row: Vec<String>) {
        self.push_row(row.into_iter().map(Cell::new).collect());
    }

    /// 需要给个别单元格上色时用这个（单元格数必须与表头一致）。
    pub fn push_row(&mut self, row: Vec<Cell>) {
        debug_assert_eq!(row.len(), self.headers.len(), "表格列数不一致");
        self.rows.push(row);
    }

    /// 手工指定某列的对齐，例如把只有 `●` 的标记列居中。
    pub fn set_align(&mut self, column: usize, align: Align) -> &mut Self {
        if let Some(slot) = self.overrides.get_mut(column) {
            *slot = Some(align);
        }
        self
    }

    pub fn print(&self) {
        let widths = self.widths();
        let aligns = self.aligns();
        let header: Vec<Cell> = self
            .headers
            .iter()
            .map(|text| Cell::tinted(*text, style::HEADER))
            .collect();
        println!("{}", line(&header, &widths, &aligns));
        println!("{}", rule(&widths));
        for row in &self.rows {
            println!("{}", line(row, &widths, &aligns));
        }
    }

    fn widths(&self) -> Vec<usize> {
        self.headers
            .iter()
            .enumerate()
            .map(|(column, header)| {
                self.rows
                    .iter()
                    .map(|row| display_width(&row[column].text))
                    .chain(std::iter::once(display_width(header)))
                    .max()
                    .unwrap_or(0)
            })
            .collect()
    }

    /// 整列都是数字（且至少有一行）时右对齐。
    ///
    /// 第一列（序号 / 车次）永远左对齐：数字列右对齐会把这列推到行首留白，很别扭。
    fn aligns(&self) -> Vec<Align> {
        (0..self.headers.len())
            .map(|column| {
                if let Some(align) = self.overrides[column] {
                    return align;
                }
                let numeric = column > 0
                    && !self.rows.is_empty()
                    && self.rows.iter().all(|row| is_numeric(&row[column].text));
                if numeric { Align::Right } else { Align::Left }
            })
            .collect()
    }
}

/// 纯数字（空字符串不算，避免可选列被误判）。
fn is_numeric(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

fn display_width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

/// 按显示宽度把文字补齐到 `width`（表格以外的行手动对齐时用）。
pub fn pad(text: &str, width: usize) -> String {
    let padding = " ".repeat(width.saturating_sub(display_width(text)));
    format!("{text}{padding}")
}

/// 表格的一行：补齐到列宽、按列对齐，行尾不留空格。
fn line(cells: &[Cell], widths: &[usize], aligns: &[Align]) -> String {
    // 末尾的空单元格直接省略，省掉行尾空白。
    let end = cells
        .iter()
        .rposition(|cell| !cell.text.is_empty())
        .map(|position| position + 1)
        .unwrap_or(0);
    let mut out = String::new();
    for (index, cell) in cells.iter().enumerate().take(end) {
        if index > 0 {
            out.push_str("  ");
        }
        let padding = widths[index].saturating_sub(display_width(&cell.text));
        let mut text = cell.text.clone();
        match aligns[index] {
            // 最后一列不补尾随空格；右对齐的补空格在左边，不受影响。
            Align::Right => text = format!("{}{text}", " ".repeat(padding)),
            Align::Center => {
                let left = padding / 2;
                text = format!("{}{text}", " ".repeat(left));
                if index + 1 < end {
                    text.push_str(&" ".repeat(padding - left));
                }
            }
            Align::Left if index + 1 < end => text.push_str(&" ".repeat(padding)),
            Align::Left => {}
        }
        out.push_str(&style::out(text, cell.style));
    }
    out
}

/// 表头下的分隔线，例如 `────  ────`。
fn rule(widths: &[usize]) -> String {
    let text = widths
        .iter()
        .map(|width| "─".repeat(*width))
        .collect::<Vec<_>>()
        .join("  ");
    style::out(text.trim_end(), style::RULE)
}

/// 键值块：`标签  值`，标签按最长的那个补齐，用于票价、同城车站这类单条输出。
///
/// 一律写 stderr（表格之外的说明性内容与标题保持一致）。
pub struct Fields {
    indent: usize,
    rows: Vec<(String, String)>,
}

impl Fields {
    pub fn new(indent: usize) -> Self {
        Self {
            indent,
            rows: Vec::new(),
        }
    }

    pub fn push(&mut self, label: &str, value: impl Into<String>) -> &mut Self {
        self.rows.push((label.to_owned(), value.into()));
        self
    }

    /// 写到 stderr（与标题、提示保持一致）。
    pub fn print(&self) {
        let width = self
            .rows
            .iter()
            .map(|(label, _)| display_width(label))
            .max()
            .unwrap_or(0);
        let indent = " ".repeat(self.indent);
        for (label, value) in &self.rows {
            eprintln!(
                "{indent}{}  {value}",
                style::err(pad(label, width), style::LABEL)
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(text: &str) -> Vec<String> {
        text.split('|').map(str::to_owned).collect()
    }

    #[test]
    fn widths_count_cjk_as_two_columns() {
        let mut table = Table::new(&["车站", "里程"]);
        table.push(plain("北京南|1318"));
        table.push(plain("广州白云|4974"));
        // 北京南 = 6 列，广州白云 = 8 列；里程 = 4 列
        assert_eq!(table.widths(), vec![8, 4]);
    }

    #[test]
    fn numeric_columns_are_right_aligned() {
        let mut table = Table::new(&["车次", "里程"]);
        table.push(plain("G1|1318"));
        table.push(plain("1461|1463"));
        assert_eq!(table.aligns(), vec![Align::Left, Align::Right]);
        let widths = table.widths();
        assert_eq!(line(&table.rows[0], &widths, &table.aligns()), "G1    1318");
        assert_eq!(line(&table.rows[1], &widths, &table.aligns()), "1461  1463");
    }

    #[test]
    fn lines_pad_by_display_width_and_have_no_trailing_space() {
        let cells = vec![Cell::new("北京南"), Cell::new("1318")];
        let text = line(&cells, &[8, 4], &[Align::Left, Align::Left]);
        assert_eq!(text, "北京南    1318");
        assert!(!text.ends_with(' '));
    }

    #[test]
    fn trailing_empty_cells_are_dropped() {
        let cells = vec![Cell::new("1"), Cell::new("北京"), Cell::new("")];
        let text = line(&cells, &[1, 4, 4], &[Align::Left; 3]);
        assert_eq!(text, "1  北京");
    }

    #[test]
    fn optional_column_of_blank_cells_stays_left_aligned() {
        let mut table = Table::new(&["序", "调向"]);
        table.push(plain("1|"));
        table.push(plain("2|调向"));
        assert_eq!(table.aligns(), vec![Align::Left, Align::Left]);
    }

    #[test]
    fn marker_columns_can_be_centered() {
        let mut table = Table::new(&["车站", "停站"]);
        table.push(plain("北京南|●"));
        table.push(plain("廊坊|"));
        table.set_align(1, Align::Center);
        assert_eq!(table.aligns(), vec![Align::Left, Align::Center]);
        let widths = table.widths();
        let aligns = table.aligns();
        assert_eq!(line(&table.rows[0], &widths, &aligns), "北京南   ●");
        // 行尾不留空格：没有标记的行只输出第一列
        assert_eq!(line(&table.rows[1], &widths, &aligns), "廊坊");
    }
}
