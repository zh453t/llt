//! `extra.dat`：企业表（S1）与调向站（S4）。
//!
//! 结构来源 `com.lltskb.lltskb.engine.ExtraDataMgr.OooOOoo()`，与
//! `tools/decode_extra.py` 一致，五段顺序排列：
//!
//! ```text
//! S1 base255 n; n × str8                                 担当企业 / 客运段
//! S2 base255 n; n × { base255 trainIndex; base255 qiyeId;
//!        1B nSt; nSt × { base255 stationIndex; 1B nJpk;
//!        nJpk × { u32 start; u32 end; str8 检票口 } } }   车次附加（检票口，本版为空）
//! S3 base255 nA; nA × base255                            复兴号 type1（橙）
//!    base255 nB; nB × base255                            复兴号 type2（蓝）
//!    base255 nC; nC × base255                            复兴号 type3（绿）
//! S4 base255 n; n × { base255 trainIndex; 1B k; k × base255 stationIndex }   调向站
//! S5 base255 n; n × base255                              市域列车
//! ```
//!
//! 本 crate **只移植 S1（交路担当）和 S4（调向站）**：复兴号标记与市域列车
//! 按项目决定不落库，S2/S3/S5 仍然结构化读过去，以便校验文件完整消费、发现布局漂移。
//!
//! 调向站是「车次 × 车站」的标记，不是车站属性：同一个站（如襄阳）只有特定车次调向，
//! 因此返回 `train_index -> 站号列表`，落库时写进对应停站的 `stops.is_turn`。

use std::collections::HashMap;

use anyhow::{Context, Result};

use crate::format::Reader;

/// 解析后的 `extra.dat`（只保留本项目需要的两段）。
#[derive(Debug, Default)]
pub struct Extra {
    /// S1：企业 / 客运段名，下标即 `jlb.dat` 里的 `company_id`。
    pub companies: Vec<String>,
    /// S4：车次下标 → 调向站下标（每趟车可能多个，如 `5815/5818`：若羌、库尔勒）。
    pub turns: HashMap<u32, Vec<u32>>,
    /// 实际读掉的字节数（应等于文件长度）。
    pub consumed: usize,
}

impl Extra {
    /// 严格解析；截断 / 越界返回错误（调用方可退回只读 S1 的 `duty::read_companies`）。
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let mut reader = Reader::new(bytes);

        // S1 企业表。
        let company_count = reader.b255("extra.dat 企业表条数")? as usize;
        let mut companies = Vec::with_capacity(company_count.min(4096));
        for _ in 0..company_count {
            companies.push(reader.string("extra.dat 企业名")?);
        }

        // S2 车次附加：必须完整走完（检票口段本版为空，但结构仍在）。
        let info_count = reader.b255("extra.dat 车次附加条数")? as usize;
        for _ in 0..info_count {
            reader.b255("extra.dat 车次")?;
            reader.b255("extra.dat 担当企业")?;
            let station_count = reader.u8("extra.dat 车站数")?;
            for _ in 0..station_count {
                reader.b255("extra.dat 车站")?;
                let gate_count = reader.u8("extra.dat 检票口数")?;
                for _ in 0..gate_count {
                    reader.u32("extra.dat 检票口起始")?;
                    reader.u32("extra.dat 检票口结束")?;
                    reader.string("extra.dat 检票口")?;
                }
            }
        }

        // S3 复兴号三张列表：跳过。
        for _ in 0..3 {
            let count = reader.b255("extra.dat 复兴号条数")? as usize;
            for _ in 0..count {
                reader.b255("extra.dat 复兴号车次")?;
            }
        }

        // S4 调向站。
        let turn_count = reader.b255("extra.dat 调向站车次数")? as usize;
        let mut turns = HashMap::with_capacity(turn_count);
        for _ in 0..turn_count {
            let train_index = reader.b255("extra.dat 调向车次")?;
            let station_count = reader.u8("extra.dat 调向站数")?;
            let mut stations = Vec::with_capacity(usize::from(station_count));
            for _ in 0..station_count {
                stations.push(reader.b255("extra.dat 调向站")?);
            }
            turns.insert(train_index, stations);
        }

        // S5 市域列车：跳过。
        let strain_count = reader.b255("extra.dat 市域列车条数")? as usize;
        for _ in 0..strain_count {
            reader.b255("extra.dat 市域列车车次")?;
        }

        Ok(Self {
            companies,
            turns,
            consumed: reader.offset(),
        })
    }

    /// 该车次在该站是否调向。
    #[cfg(test)]
    pub fn is_turn(&self, train_index: u32, station_index: u32) -> bool {
        self.turns
            .get(&train_index)
            .is_some_and(|stations| stations.contains(&station_index))
    }

    /// `extra.dat` S4 里的调向车次数。
    pub fn turn_train_count(&self) -> usize {
        self.turns.len()
    }

    /// `extra.dat` S4 里的调向站条数（同一条记录里多个站分别计数）。
    pub fn turn_station_count(&self) -> usize {
        self.turns.values().map(Vec::len).sum()
    }
}

/// 读 `extra.dat` 并解析；缺失或损坏只记 note。
///
/// 返回 `(extra, 企业表)`：解析失败时退回只读 S1，交路的担当企业仍然可用。
pub fn load(
    shards: &crate::archive::ShardDir,
    notes: &mut Vec<String>,
) -> (Option<Extra>, Vec<String>) {
    let Ok(bytes) = shards.read("extra.dat") else {
        notes.push("缺少 extra.dat，担当企业显示为编号，调向站不可用".to_owned());
        return (None, Vec::new());
    };
    from_bytes(&bytes, notes)
}

/// [`load`] 的纯函数部分，便于单测覆盖「企业表要随解析结果一起返回」。
fn from_bytes(bytes: &[u8], notes: &mut Vec<String>) -> (Option<Extra>, Vec<String>) {
    match Extra::parse(bytes).with_context(|| "解析 extra.dat 失败") {
        Ok(extra) => {
            if extra.consumed != bytes.len() {
                notes.push(format!(
                    "extra.dat 解析到 {} / {} 字节，可能有新字段（调向站已读）",
                    extra.consumed,
                    bytes.len()
                ));
            }
            // 企业表（S1）在解析成功时同样要交给交路用，否则担当会退化成 `?id`。
            let companies = extra.companies.clone();
            (Some(extra), companies)
        }
        Err(err) => {
            notes.push(format!("{err:#}（只取企业表，调向站不可用）"));
            (None, crate::duty::read_companies(bytes).unwrap_or_default())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn fixture() -> Option<Vec<u8>> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../out/data/an/extra.dat");
        path.exists().then(|| std::fs::read(path).unwrap())
    }

    #[test]
    fn parses_repo_fixture() {
        let Some(bytes) = fixture() else {
            return;
        };
        let extra = Extra::parse(&bytes).unwrap();
        assert_eq!(extra.companies.len(), 373);
        assert_eq!(extra.turn_train_count(), 1_061);
        assert_eq!(extra.turn_station_count(), 1_196);
        assert_eq!(extra.consumed, bytes.len());
        // 5815/5818 → 若羌、库尔勒；D41 → 绥德。
        assert_eq!(
            extra.turns.get(&98).map(Vec::as_slice),
            Some(&[1975, 1273][..])
        );
        assert_eq!(extra.turns.get(&4262).map(Vec::as_slice), Some(&[2235][..]));
    }

    #[test]
    fn parses_minimal_five_sections() {
        let mut bytes = Vec::new();
        // S1：1 个企业 "甲"（str8：1 字节长度 + UTF-8）。
        bytes.extend([0, 1, 3]);
        bytes.extend("甲".as_bytes());
        // S2：0 条。
        bytes.extend([0, 0]);
        // S3：三张列表，各 0 条。
        bytes.extend([0, 0, 0, 0, 0, 0]);
        // S4：1 个车次（7）2 个调向站（3、4）。
        bytes.extend([0, 1, 0, 7, 2, 0, 3, 0, 4]);
        // S5：0 条。
        bytes.extend([0, 0]);
        let extra = Extra::parse(&bytes).unwrap();
        assert_eq!(extra.companies, vec!["甲".to_owned()]);
        assert!(extra.is_turn(7, 3));
        assert!(extra.is_turn(7, 4));
        assert!(!extra.is_turn(7, 5));
        assert!(!extra.is_turn(8, 3));
        assert_eq!(extra.consumed, bytes.len());
    }

    #[test]
    fn truncated_tail_is_an_error() {
        let bytes = [0, 1, 1, b'a', 0, 0, 0, 0, 0, 0, 0, 1, 0, 7, 2, 0, 3];
        assert!(Extra::parse(&bytes).is_err());
    }

    /// 回归：解析成功时也要把企业表交给交路，否则 GUI / CLI 的担当会退化成 `?359`。
    #[test]
    fn load_returns_companies_on_success() {
        let Some(bytes) = fixture() else {
            eprintln!("跳过：缺少 out/data/an/extra.dat");
            return;
        };
        let mut notes = Vec::new();
        let (extra, companies) = from_bytes(&bytes, &mut notes);
        let extra = extra.expect("fixture 应能解析");
        assert!(!companies.is_empty(), "解析成功时企业表不能为空");
        assert_eq!(companies.len(), extra.companies.len());
        // jlb.dat 的 company_id 全部能落到企业表上。
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../out/data/an/jlb.dat");
        if let Ok(jlb) = std::fs::read(path) {
            let duties = crate::duty::Duties::parse(&jlb, &companies).unwrap();
            let bad: Vec<&str> = duties
                .items
                .iter()
                .map(|d| d.company.as_str())
                .filter(|c| c.starts_with('?'))
                .collect();
            assert!(
                bad.is_empty(),
                "有 {} 条交路的企业未解析：{:?}",
                bad.len(),
                bad.first()
            );
        }
    }
}
