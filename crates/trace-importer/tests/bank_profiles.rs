//! 脱敏银行表头全量回归套件 + 双 TOML 规则热加载验证。
//! 以后每接入一家新银行或新改版表头，只需往 `tests/bank_profiles/` 增加 1 个脱敏 `.toml` 样例，
//! 更新 `rules/ledger-rules.toml` / `rules/account-rules.toml` 后运行 `cargo test -p trace-importer`，
//! 即可一次性回归过去接入的全部银行格式，杜绝改坏老银行。

use serde::Deserialize;
use std::path::{Path, PathBuf};
use trace_importer::{
    analyze_file_with_rules, materialize, CellVal, FileKind, ImportAnalysis, RawSheet, RawWorkbook,
    RuleBundle, TableMode, BUILTIN_ACCOUNT_TOML, BUILTIN_LEDGER_TOML,
};

#[derive(Debug, Deserialize)]
struct BankProfileFixture {
    name: String,
    sheets: Vec<SheetFixture>,
    expect: ExpectFixture,
}

#[derive(Debug, Deserialize)]
struct SheetFixture {
    name: String,
    rows: Vec<Vec<String>>,
}

#[derive(Debug, Default, Deserialize)]
struct ExpectFixture {
    selected_sheet: usize,
    mode: String,
    owner_account: String,
    owner_name: Option<String>,
    owner_cards: Option<String>,
    bank_name: Option<String>,
    id_number_masked: Option<String>,
    phone_masked: Option<String>,
    blank_self_card_rows: Option<usize>,
    reverse_order: Option<bool>,
    excluded_footer_rows: Option<usize>,
    #[serde(default)]
    zero_conflicts: bool,
    min_extra_clues: Option<usize>,
}

fn parse_mode(s: &str) -> TableMode {
    match s {
        "SingleAccountDirection" => TableMode::SingleAccountDirection,
        "SingleAccountSplitAmt" => TableMode::SingleAccountSplitAmt,
        "SingleAccountSignedAmt" => TableMode::SingleAccountSignedAmt,
        "DualParty" => TableMode::DualParty,
        other => panic!("unknown expected TableMode: {other}"),
    }
}

fn to_raw_workbook(fix: &BankProfileFixture) -> RawWorkbook {
    let sheets = fix
        .sheets
        .iter()
        .map(|s| RawSheet {
            name: s.name.clone(),
            row_offset: 0,
            col_offset: 0,
            rows: s
                .rows
                .iter()
                .map(|r| {
                    r.iter()
                        .map(|c| {
                            if c.trim().is_empty() {
                                CellVal::Empty
                            } else {
                                CellVal::Text(c.trim().to_owned())
                            }
                        })
                        .collect()
                })
                .collect(),
            formulas: Vec::new(),
            formula_check_supported: true,
        })
        .collect();
    RawWorkbook {
        path_name: format!("{}.xlsx", fix.name),
        hash: format!("synthetic-profile-{}", fix.name),
        kind: FileKind::Xlsx,
        encoding: "XLSX".into(),
        delimiter: None,
        warnings: Vec::new(),
        sheets,
    }
}

#[test]
fn all_anonymized_bank_profiles_regress_cleanly_against_builtin_dual_tomls() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/bank_profiles");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|x| x.path()))
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("toml"))
        .collect();
    files.sort();
    assert!(
        files.len() >= 3,
        "expected at least 3 anonymized bank profiles in {}",
        dir.display()
    );

    let rules = RuleBundle::builtin();
    for file in files {
        let content = std::fs::read_to_string(&file).unwrap();
        let fix: BankProfileFixture = toml::from_str(&content)
            .unwrap_or_else(|e| panic!("failed parsing {}: {e}", file.display()));
        let wb = to_raw_workbook(&fix);
        let analysis = ImportAnalysis::analyze_workbook_with_rules(wb, None, rules);
        let plan = analysis.default_plan();
        let tag = &fix.name;

        assert_eq!(analysis.selected_sheet, fix.expect.selected_sheet, "{tag}");
        assert_eq!(analysis.mode, parse_mode(&fix.expect.mode), "{tag}");
        assert_eq!(plan.owner_account, fix.expect.owner_account, "{tag}");
        if let Some(n) = &fix.expect.owner_name {
            assert_eq!(&plan.owner_name, n, "{tag}");
        }
        if let Some(c) = &fix.expect.owner_cards {
            assert_eq!(&plan.owner_cards, c, "{tag}");
        }
        if let Some(b) = &fix.expect.bank_name {
            assert_eq!(
                analysis
                    .extracted_meta
                    .bank_name
                    .as_ref()
                    .map(|m| m.value.as_str()),
                Some(b.as_str()),
                "{tag}"
            );
        }
        if let Some(id) = &fix.expect.id_number_masked {
            assert_eq!(
                analysis
                    .extracted_meta
                    .id_number_masked
                    .as_ref()
                    .map(|m| m.value.as_str()),
                Some(id.as_str()),
                "{tag}"
            );
        }
        if let Some(ph) = &fix.expect.phone_masked {
            assert_eq!(
                analysis
                    .extracted_meta
                    .phone_masked
                    .as_ref()
                    .map(|m| m.value.as_str()),
                Some(ph.as_str()),
                "{tag}"
            );
        }
        if let Some(blanks) = fix.expect.blank_self_card_rows {
            assert_eq!(analysis.blank_self_card_rows, blanks, "{tag}");
        }
        if let Some(rev) = fix.expect.reverse_order {
            assert_eq!(analysis.detected_reverse_order, rev, "{tag}");
        }
        if let Some(foot) = fix.expect.excluded_footer_rows {
            assert_eq!(analysis.excluded_footer_rows.len(), foot, "{tag}");
        }
        if fix.expect.zero_conflicts {
            assert!(
                analysis.conflicts.is_empty(),
                "{tag} unexpected conflicts: {:?}",
                analysis.conflicts
            );
        }
        if let Some(min_clues) = fix.expect.min_extra_clues {
            assert!(
                analysis.extra_clue_columns.len() >= min_clues,
                "{tag} expected >= {min_clues} extra clues, got {}",
                analysis.extra_clue_columns.len()
            );
        }
        // 确保每个银行样例都能无报错物化为标准合同 v1
        let std_wb = materialize(&analysis, &plan)
            .unwrap_or_else(|e| panic!("{tag} materialize failed: {e}"));
        assert!(
            std_wb.meta["提取版本"].contains("ledger-rules-v1")
                && std_wb.meta["提取版本"].contains("account-rules-v1"),
            "{tag} missing dual rule versions in 提取版本: {}",
            std_wb.meta["提取版本"]
        );
    }
}

#[test]
fn external_dual_toml_rules_dir_adapts_brand_new_bank_without_code_changes() {
    // 模拟未来一家新银行使用生僻表头：「某行特供方向栏」与「某行开户客户全称」
    let dir = std::env::temp_dir().join(format!("sqq-custom-rules-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);

    let custom_ledger = BUILTIN_LEDGER_TOML
        .replace(
            "version = \"ledger-rules-v1\"",
            "version = \"ledger-rules-v1.1-custom\"",
        )
        .replace("\"借贷标记\",", "\"借贷标记\", \"某行特供方向栏\",");
    let custom_account = BUILTIN_ACCOUNT_TOML
        .replace(
            "version = \"account-rules-v1\"",
            "version = \"account-rules-v1.1-custom\"",
        )
        .replace("\"被查询人\",", "\"被查询人\", \"某行开户客户全称\",");

    std::fs::write(dir.join("ledger-rules.toml"), custom_ledger).unwrap();
    std::fs::write(dir.join("account-rules.toml"), custom_account).unwrap();

    let csv_path = dir.join("new-bank.csv");
    let csv = "\
某行开户客户全称,合成新银行客户,账号,0099112233445566778\n\
交易日期,某行特供方向栏,交易金额,账户余额,对方账号\n\
2025-06-01,贷,8800.00,8800.00,ACCT-F\n";
    std::fs::write(&csv_path, csv).unwrap();

    // 1. 用外部热加载的双 TOML 规则分析：无需改一行 Rust 代码即自动识别
    let loaded = RuleBundle::load_from_dir(Path::new(&dir)).unwrap();
    let analysis = analyze_file_with_rules(&csv_path, None, &loaded).unwrap();
    assert_eq!(analysis.mode, TableMode::SingleAccountDirection);
    let plan = analysis.default_plan();
    assert_eq!(plan.owner_name, "合成新银行客户");
    assert_eq!(plan.owner_account, "0099112233445566778");
    assert_eq!(
        analysis.rules_version,
        "ledger:ledger-rules-v1.1-custom|account:account-rules-v1.1-custom"
    );
    let std_wb = materialize(&analysis, &plan).unwrap();
    assert_eq!(std_wb.rows.len(), 1);
    assert_eq!(std_wb.rules_digest, loaded.digest());
    assert_ne!(loaded.digest(), RuleBundle::builtin().digest());
    assert!(std_wb.meta["提取版本"].contains(loaded.digest()));

    // P2.6 ⑥ 反例：外部规则目录缺失、空目录、语法损坏均必须显式报错，严禁静默回退内置规则
    let missing_dir = dir.join("definitely-not-exists");
    let err_missing = RuleBundle::load_from_dir(&missing_dir).unwrap_err();
    assert!(err_missing.contains("不存在"));

    let empty_dir = std::env::temp_dir().join(format!("sqq-empty-rules-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&empty_dir);
    let err_empty = RuleBundle::load_from_dir(&empty_dir).unwrap_err();
    assert!(err_empty.contains("未找到"));

    let broken_dir = std::env::temp_dir().join(format!("sqq-broken-rules-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&broken_dir);
    std::fs::write(
        broken_dir.join("ledger-rules.toml"),
        "version = [broken toml",
    )
    .unwrap();
    let err_broken = RuleBundle::load_from_dir(&broken_dir).unwrap_err();
    assert!(err_broken.contains("解析 ledger-rules.toml 失败"));

    // 验证 SHENQIANQIAN_RULES_DIR 指向损坏目录时 analyze_file() 与 active_checked() 显式报错而非静默回退
    std::env::set_var("SHENQIANQIAN_RULES_DIR", &broken_dir);
    let env_err = trace_importer::analyze_file(&csv_path, None)
        .err()
        .expect("外部规则损坏时必须显式报错");
    assert!(env_err.contains("SHENQIANQIAN_RULES_DIR"));
    std::env::remove_var("SHENQIANQIAN_RULES_DIR");

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&empty_dir);
    let _ = std::fs::remove_dir_all(&broken_dir);
}
