//! M5 Task 30: the presets (R-M5-19) and the alignment options (alg/13 SQL-FMT-01 step 5).

mod common;

use common::{format_in, formats, pg, width};
use sql_fmt::{
    ClauseBreak, CommaStyle, FormatOptions, Indent, KeywordCase, LogicalOperatorStyle, Preset,
};

#[test]
fn default_preset_is_r_m5_19() {
    let d = FormatOptions::default();
    assert_eq!(d, FormatOptions::preset(Preset::Default));
    assert_eq!(d.keyword_case, KeywordCase::Upper);
    assert_eq!(d.indent, Indent::Spaces(4));
    assert_eq!(d.line_width, 100);
    assert_eq!(d.comma, CommaStyle::Trailing);
    assert_eq!(d.logical_operator, LogicalOperatorStyle::Before);
    assert_eq!(d.blank_lines_between_statements, 1);
    assert!(d.values_matrix);
    assert!(!d.align_aliases && !d.align_column_defs && !d.align_assignments);
    assert_eq!(d.max_align_width, 40);
    let c = FormatOptions::preset(Preset::Compact);
    assert_eq!(
        (c.indent, c.clause_break),
        (Indent::Tab, ClauseBreak::Always)
    );
    let a = FormatOptions::preset(Preset::Aligned);
    assert!(a.align_aliases && a.align_column_defs && a.align_assignments);
    // Out-of-range numbers are clamped where they are read.
    let wild = FormatOptions {
        line_width: 3,
        indent: Indent::Spaces(0),
        blank_lines_between_statements: 9,
        ..FormatOptions::default()
    };
    assert_eq!(wild.line_width(), 20);
    assert_eq!(wild.blank_lines(), 2);
    assert_eq!(wild.indent_style(), sql_fmt::print::IndentStyle::Spaces(1));
}

#[test]
fn compact_preset_matches_dbeaver_like_goldens() {
    let compact = FormatOptions::preset(Preset::Compact);
    // alg/13 SQL-FMT-01's DBeaver Compact scenario, byte for byte.
    assert_eq!(
        format_in("select * from mytable;", pg(), &compact).output,
        "SELECT\n\t*\nFROM\n\tmytable;"
    );
    assert_eq!(
        formats(
            "select a, b from t where x = 1 and y = 2 order by a",
            pg(),
            &compact
        ),
        "SELECT\n\ta,\n\tb\nFROM\n\tt\nWHERE\n\tx = 1\n\tAND y = 2\nORDER BY\n\ta"
    );
    assert_eq!(
        formats("update t set a = 1 where b = 2", pg(), &compact),
        "UPDATE t\nSET\n\ta = 1\nWHERE\n\tb = 2"
    );
    // A clause inside an expression keeps to its line when it fits.
    assert_eq!(
        formats(
            "select count(*) filter (where a > 1) from t",
            pg(),
            &compact
        ),
        "SELECT\n\tcount(*) FILTER (WHERE a > 1)\nFROM\n\tt"
    );
}

#[test]
fn aligned_column_defs() {
    // alg/13: `CREATE TABLE t (id int primary key, name text not null)` → aligned columns.
    let opts = FormatOptions {
        align_column_defs: true,
        ..FormatOptions::default()
    };
    assert_eq!(
        formats(
            "CREATE TABLE t (id int primary key, name text not null)",
            pg(),
            &opts
        ),
        "CREATE TABLE t (\n    id   int  PRIMARY KEY,\n    name text NOT NULL\n)"
    );
    // Display width: Turkish letters count one column each.
    assert_eq!(
        formats(
            "create table t (ğşı int not null, ad text, CONSTRAINT k unique (ad))",
            pg(),
            &opts
        ),
        "CREATE TABLE t (\n    ğşı int  NOT NULL,\n    ad  text,\n    CONSTRAINT k UNIQUE (ad)\n)"
    );
    // Without the option a short table stays on one line.
    assert_eq!(
        formats(
            "CREATE TABLE t (id int primary key, name text not null)",
            pg(),
            &FormatOptions::default()
        ),
        "CREATE TABLE t (id int PRIMARY KEY, name text NOT NULL)"
    );
}

#[test]
fn aligned_aliases_and_assignments_only_when_broken() {
    let aligned = FormatOptions {
        line_width: 40,
        ..FormatOptions::preset(Preset::Aligned)
    };
    assert_eq!(
        formats(
            "select a.id as id, a.full_name as name, b.x total from a join b on a.id = b.id",
            pg(),
            &aligned
        ),
        "SELECT\n    a.id        AS id,\n    a.full_name AS name,\n    b.x         total\nFROM a\nJOIN b\n    ON a.id = b.id"
    );
    assert_eq!(
        formats(
            "update t set a = 1, long_name = 2 where id = 3",
            pg(),
            &aligned
        ),
        "UPDATE t\nSET\n    a         = 1,\n    long_name = 2\nWHERE id = 3"
    );
    // A list that fits on one line is never padded.
    assert_eq!(
        formats("select a as x, bbb as y from t", pg(), &aligned),
        "SELECT a AS x, bbb AS y FROM t"
    );
    // Leading commas: the first row is indented so its cells line up.
    let leading = FormatOptions {
        comma: CommaStyle::Leading,
        ..aligned.clone()
    };
    assert_eq!(
        formats(
            "update t set a = 1, long_name = 2 where id = 3",
            pg(),
            &leading
        ),
        "UPDATE t\nSET\n      a         = 1\n    , long_name = 2\nWHERE id = 3"
    );
}

#[test]
fn cells_wider_than_40_columns_are_not_aligned() {
    let opts = FormatOptions {
        line_width: 60,
        ..FormatOptions::preset(Preset::Aligned)
    };
    let long = "x".repeat(45);
    let out = formats(
        &format!("select a as p, {long} as q, bb as r from t"),
        pg(),
        &opts,
    );
    assert_eq!(
        out,
        format!("SELECT\n    a  AS p,\n    {long} AS q,\n    bb AS r\nFROM t")
    );
}

#[test]
fn options_change_only_their_mark() {
    let text = "select a, b from t where x = 1 and y = 2 and z = 3";
    let narrow = width(30);
    let after = FormatOptions {
        logical_operator: LogicalOperatorStyle::After,
        ..narrow.clone()
    };
    assert_eq!(
        formats(text, pg(), &after),
        "SELECT\n    a,\n    b\nFROM t\nWHERE\n    x = 1 AND\n    y = 2 AND\n    z = 3"
    );
    let two = FormatOptions {
        indent: Indent::Spaces(2),
        keyword_case: KeywordCase::Lower,
        ..narrow.clone()
    };
    assert_eq!(
        formats(
            "SELECT A, B FROM T WHERE X = 1 AND Y = 2 AND Z = 3",
            pg(),
            &two
        ),
        "select\n  A,\n  B\nfrom T\nwhere\n  X = 1\n  and Y = 2\n  and Z = 3"
    );
    let preserve = FormatOptions {
        keyword_case: KeywordCase::Preserve,
        ..FormatOptions::default()
    };
    assert_eq!(
        formats("Select a fRoM t", pg(), &preserve),
        "Select a fRoM t"
    );
}
