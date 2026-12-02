//! M5 Task 3: the generated `SyntaxKind`, the typed-node tables and the required-child
//! metadata `validate_strict` reads (SQL-PARSE-02 data; alg/11 :108, :116).

mod support;

use std::collections::BTreeSet;

use sql_syntax::{SyntaxKind, ast, required_children};
use support::{kind_named, rules};

/// Task 1a's hand-written `SyntaxKind`, in `repr` order (frozen here when Task 3 replaced the
/// hand-written file with the generated one). Tasks 4a and 4b name these kinds.
const T1A_NAMES: &str = "
TOMBSTONE EOF WHITESPACE NEWLINE LINE_COMMENT BLOCK_COMMENT HINT_COMMENT EXECUTABLE_COMMENT
WORD QUOTED_IDENT UNICODE_QUOTED_IDENT STRING DOLLAR_STRING NUMBER BIT_STRING HEX_STRING
INLINE_DATA POSITIONAL_PARAM QUESTION_PARAM NAMED_PARAM USER_VAR SYSTEM_VAR CLIENT_VAR OP
L_PAREN R_PAREN L_BRACK R_BRACK L_BRACE R_BRACE COMMA SEMICOLON DOT CLIENT_COMMAND UNKNOWN
IDENT ERROR SOURCE_FILE UNKNOWN_STMT NAME NAME_REF QUALIFIED_NAME ALIAS COLUMN_ALIAS_LIST
COLUMN_LIST SELECT_STMT PAREN_QUERY SET_OPERATION SELECT_CORE SELECT_MODIFIERS DISTINCT_CLAUSE
DISTINCT_ON TARGET_LIST TARGET STAR INTO_CLAUSE INTO_TABLE INTO_OUTFILE INTO_DUMPFILE INTO_VARS
CHARACTER_SET_CLAUSE EXPORT_OPTIONS EXPORT_OPTION FROM_CLAUSE PAREN_FROM_ITEM TABLE_REF
PARTITION_LIST SYSTEM_TIME_CLAUSE INDEX_HINT INDEXED_BY TABLE_SAMPLE SUBQUERY_REF FUNCTION_REF
JOIN_EXPR JOIN_TYPE ON_CONSTRAINT USING_CONSTRAINT WHERE_CLAUSE WHERE_CURRENT_OF
GROUP_BY_CLAUSE GROUPING_SETS EMPTY_GROUPING_SET HAVING_CLAUSE WINDOW_CLAUSE NAMED_WINDOW
WINDOW_SPEC PARTITION_BY_CLAUSE FRAME_CLAUSE FRAME_BOUND FRAME_EXCLUSION ORDER_BY_CLAUSE
SORT_ITEM LIMIT_CLAUSE OFFSET_CLAUSE FETCH_CLAUSE LOCKING_CLAUSE LOCK_STRENGTH WITH_CLAUSE
COMMON_TABLE_EXPR MATERIALIZED SEARCH_CLAUSE CYCLE_CLAUSE VALUES_STMT VALUES_ROW TABLE_STMT
INSERT_STMT INSERT_PRIORITY CONFLICT_RESOLUTION OVERRIDING_CLAUSE DEFAULT_VALUES
INSERT_SET_LIST ROW_ALIAS ON_CONFLICT_CLAUSE CONFLICT_TARGET CONFLICT_ACTION
ON_DUPLICATE_KEY_CLAUSE SET_ITEM RETURNING_CLAUSE RETURNING_WITH UPDATE_STMT DELETE_STMT
DELETE_TARGETS DELETE_USING MERGE_STMT MERGE_WHEN MERGE_ACTION MISSING_EXPR LITERAL INTRODUCER
COLUMN_REF PARAM_EXPR VAR_EXPR BIN_EXPR BIN_OP OPERATOR_NAME PREFIX_EXPR POSTFIX_EXPR
PAREN_EXPR ROW_EXPR CALL_EXPR ARG_LIST ARG SEPARATOR_CLAUSE WITHIN_GROUP_CLAUSE FILTER_CLAUSE
OVER_CLAUSE SPECIAL_FORM_CALL SPECIAL_FORM_ARG CAST_EXPR CASE_EXPR CASE_WHEN CASE_ELSE
EXISTS_EXPR SUBQUERY_EXPR IN_EXPR BETWEEN_EXPR LIKE_EXPR IS_EXPR QUANTIFIED_EXPR ARRAY_EXPR
INDEX_EXPR FIELD_EXPR COLLATE_EXPR AT_TIME_ZONE_EXPR INTERVAL_EXPR INTERVAL_UNIT TYPED_LITERAL
DEFAULT_EXPR NEXT_VALUE_EXPR TYPE_REF TYPE_MODIFIERS ARRAY_BOUNDS CREATE_TABLE_STMT OR_REPLACE
IF_NOT_EXISTS IF_EXISTS PARTITION_OF PARTITION_BOUND TABLE_ELEMENT_LIST LIKE_TABLE LIKE_OPTION
INHERITS_CLAUSE TABLE_OPTIONS TABLE_OPTION ON_COMMIT_CLAUSE TABLESPACE_CLAUSE CREATE_TABLE_AS
COLUMN_DEF COLUMN_CONSTRAINT NOT_NULL_CONSTRAINT NULL_CONSTRAINT DEFAULT_CONSTRAINT
PRIMARY_KEY_CONSTRAINT UNIQUE_CONSTRAINT CHECK_CONSTRAINT REFERENCES_CONSTRAINT
GENERATED_CONSTRAINT IDENTITY_OPTIONS AUTO_INCREMENT ON_UPDATE_CONSTRAINT COLLATE_CONSTRAINT
COMMENT_CONSTRAINT VISIBILITY_CONSTRAINT SQLITE_CONFLICT_CLAUSE TABLE_CONSTRAINT
TABLE_PRIMARY_KEY TABLE_UNIQUE TABLE_CHECK TABLE_FOREIGN_KEY TABLE_INDEX TABLE_EXCLUDE
FOREIGN_KEY_CLAUSE REFERENTIAL_ACTION DEFERRABLE INDEX_COLUMN_LIST INDEX_COLUMN
INDEX_PARAMETERS INCLUDE_CLAUSE CREATE_VIEW_STMT VIEW_ALGORITHM DEFINER_CLAUSE SQL_SECURITY
CHECK_OPTION CREATE_INDEX_STMT INDEX_OPTION CREATE_SCHEMA_STMT CREATE_FUNCTION_STMT
CREATE_PROCEDURE_STMT PARAM_LIST PARAM PARAM_DEFAULT RETURNS_CLAUSE ROUTINE_OPTION ROUTINE_BODY
CREATE_TRIGGER_STMT TRIGGER_TIMING TRIGGER_EVENT REFERENCING_CLAUSE TRIGGER_ORDER
TRIGGER_ACTION TRIGGER_BODY ALTER_TABLE_STMT ADD_COLUMN DROP_COLUMN ALTER_COLUMN
ALTER_COLUMN_ACTION MODIFY_COLUMN CHANGE_COLUMN COLUMN_POSITION ADD_CONSTRAINT DROP_CONSTRAINT
RENAME_TABLE RENAME_COLUMN SET_SCHEMA OWNER_TO UNKNOWN_ALTER_ACTION DROP_STMT OBJECT_KIND
DROP_TARGET TRUNCATE_STMT BEGIN_STMT TRANSACTION_MODE COMMIT_STMT ROLLBACK_STMT SAVEPOINT_STMT
RELEASE_STMT SET_STMT SET_ASSIGNMENT SET_VALUE SHOW_STMT EXPLAIN_STMT EXPLAIN_OPTIONS
EXPLAIN_FLAG EXPLAIN_OPTION GRANT_STMT REVOKE_STMT PRIVILEGE_LIST PRIVILEGE GRANTEE
CREATE_SEQUENCE_STMT ALTER_SEQUENCE_STMT CREATE_TYPE_STMT CREATE_DOMAIN_STMT
CREATE_EXTENSION_STMT CREATE_POLICY_STMT CREATE_EVENT_STMT CREATE_VIRTUAL_TABLE_STMT
CREATE_USER_STMT CREATE_ROLE_STMT ALTER_STMT RENAME_STMT COMMENT_STMT RESET_STMT USE_STMT
XA_STMT COPY_STMT LOAD_DATA_STMT CALL_STMT DO_STMT LOCK_STMT UNLOCK_STMT VACUUM_STMT
ANALYZE_STMT REINDEX_STMT PRAGMA_STMT ATTACH_STMT DETACH_STMT PREPARE_STMT EXECUTE_STMT
DEALLOCATE_STMT DECLARE_CURSOR_STMT FETCH_STMT CLOSE_STMT LISTEN_STMT UNLISTEN_STMT NOTIFY_STMT
DISCARD_STMT REFRESH_MATVIEW_STMT HANDLER_STMT ADMIN_STMT COMPOUND_STMT CHECKPOINT_STMT
";

#[test]
fn every_ungram_node_has_a_kind_and_a_typed_node() {
    let rules = rules();
    assert!(rules.len() > 200, "{}", rules.len());
    let mut enums = 0;
    for r in &rules {
        if r.is_enum() {
            enums += 1;
            // A typed enum with no node kind of its own, and a category kind for the
            // required-child metadata.
            let e = ast::ENUMS
                .iter()
                .find(|e| e.name == r.name)
                .unwrap_or_else(|| panic!("no typed enum for {}", r.name));
            assert!(e.category.is_category(), "{}", r.name);
            assert_eq!(format!("{:?}", e.category), r.kind_name());
            assert!(!ast::NODES.iter().any(|n| n.name == r.name), "{}", r.name);
            continue;
        }
        let kind = kind_named(&r.kind_name())
            .unwrap_or_else(|| panic!("no SyntaxKind {} for rule {}", r.kind_name(), r.name));
        assert!(kind.is_node(), "{kind:?}");
        let node = ast::NODES
            .iter()
            .find(|n| n.name == r.name)
            .unwrap_or_else(|| panic!("no typed node for {}", r.name));
        assert_eq!(node.kind, kind, "{}", r.name);
        assert!((node.can_cast)(kind), "{}", r.name);
        assert!(!(node.can_cast)(SyntaxKind::ERROR), "{}", r.name);
    }
    assert!(enums >= 10, "{enums}");
    // The other way round: every typed node is a rule or a statement declared ahead, and every
    // node kind but `ERROR` has exactly one typed node.
    let rule_names: BTreeSet<&str> = rules.iter().map(|r| r.name.as_str()).collect();
    let ahead: BTreeSet<SyntaxKind> = SyntaxKind::DECLARED_AHEAD.into_iter().collect();
    for n in ast::NODES {
        assert!(
            rule_names.contains(n.name) || ahead.contains(&n.kind),
            "{} is neither a rule nor declared ahead",
            n.name
        );
    }
    let typed: Vec<SyntaxKind> = ast::NODES.iter().map(|n| n.kind).collect();
    let typed_set: BTreeSet<SyntaxKind> = typed.iter().copied().collect();
    assert_eq!(typed.len(), typed_set.len(), "a kind with two typed nodes");
    let node_kinds: BTreeSet<SyntaxKind> = SyntaxKind::ALL
        .into_iter()
        .filter(|k| k.is_node() && *k != SyntaxKind::ERROR)
        .collect();
    assert_eq!(typed_set, node_kinds);
    // A typed enum casts exactly its members' kinds.
    let expr = ast::ENUMS.iter().find(|e| e.name == "Expr").unwrap();
    assert!((expr.can_cast)(SyntaxKind::BIN_EXPR));
    assert!((expr.can_cast)(SyntaxKind::COLUMN_REF));
    assert!(!(expr.can_cast)(SyntaxKind::QUALIFIED_NAME));
    assert!(
        !(expr.can_cast)(SyntaxKind::EXPR),
        "a category is never a tree kind"
    );
}

#[test]
fn generated_kinds_equal_the_t1a_names() {
    let t1a: Vec<&str> = T1A_NAMES.split_whitespace().collect();
    assert_eq!(t1a.len(), 322);
    // Kinds a dialect fragment (Tasks 13-17) adds, and the categories, are the only names the
    // generator may add; Task 1a's names keep their names and their relative order, and the
    // token kinds keep their exact values (`TokenSet` bits).
    let fragment_nodes: BTreeSet<String> = rules()
        .iter()
        .filter(|r| r.file != "core.ungram" && !r.is_enum())
        .map(|r| r.kind_name())
        .collect();
    let generated: Vec<String> = SyntaxKind::ALL
        .iter()
        .filter(|k| !k.is_category())
        .map(|k| format!("{k:?}"))
        .filter(|n| !fragment_nodes.contains(n) || t1a.contains(&n.as_str()))
        .collect();
    assert_eq!(generated, t1a);
    for (i, name) in t1a.iter().enumerate().take(36) {
        assert_eq!(SyntaxKind::ALL[i], kind_named(name).unwrap(), "{name}");
    }
    assert_eq!(SyntaxKind::LAST_TOKEN, SyntaxKind::IDENT);
    assert_eq!(SyntaxKind::LAST_TOKEN as usize, 35);
    // Categories come last, after every node kind.
    let first_category = SyntaxKind::ALL
        .iter()
        .position(|k| k.is_category())
        .unwrap();
    assert!(
        SyntaxKind::ALL[first_category..]
            .iter()
            .all(|k| k.is_category())
    );
    assert_eq!(
        SyntaxKind::CATEGORIES.len(),
        SyntaxKind::ALL.len() - first_category
    );
}

#[test]
fn required_children_are_listed_for_strict() {
    assert!(required_children(SyntaxKind::WHERE_CLAUSE).contains(&SyntaxKind::EXPR));
    // Every required direct child, in order, repeated as often as it is required.
    assert_eq!(
        required_children(SyntaxKind::WHERE_CLAUSE),
        &[SyntaxKind::EXPR]
    );
    assert_eq!(
        required_children(SyntaxKind::BETWEEN_EXPR),
        &[SyntaxKind::EXPR, SyntaxKind::EXPR, SyntaxKind::EXPR]
    );
    assert_eq!(
        required_children(SyntaxKind::BIN_EXPR),
        &[SyntaxKind::EXPR, SyntaxKind::BIN_OP, SyntaxKind::EXPR]
    );
    // Both CAST forms need the operand and the type: the alternatives' common part.
    assert_eq!(
        required_children(SyntaxKind::CAST_EXPR),
        &[SyntaxKind::EXPR, SyntaxKind::TYPE_REF]
    );
    // `X (',' X)*` requires one X; an optional or repeated child is never required.
    assert_eq!(
        required_children(SyntaxKind::FROM_CLAUSE),
        &[SyntaxKind::FROM_ITEM]
    );
    assert_eq!(
        required_children(SyntaxKind::JOIN_EXPR),
        &[
            SyntaxKind::FROM_ITEM,
            SyntaxKind::JOIN_TYPE,
            SyntaxKind::FROM_ITEM
        ]
    );
    assert_eq!(
        required_children(SyntaxKind::SET_ITEM),
        &[SyntaxKind::SET_TARGET, SyntaxKind::EXPR]
    );
    assert!(required_children(SyntaxKind::UNKNOWN_STMT).is_empty());
    assert!(required_children(SyntaxKind::ORDER_BY_CLAUSE).contains(&SyntaxKind::SORT_ITEM));
    // Tokens, `ERROR`, the categories and the statements declared ahead require nothing.
    for k in [
        SyntaxKind::WORD,
        SyntaxKind::ERROR,
        SyntaxKind::EXPR,
        // ## m5-t14b (named exception): `COPY_STMT` has its rule (`pg_stmt.ungram`).
        SyntaxKind::CHECKPOINT_STMT,
    ] {
        assert!(required_children(k).is_empty(), "{k:?}");
    }
    // A category covers its members (recursively: `GroupingElement` holds `Expr`), a node
    // kind covers itself only.
    assert!(SyntaxKind::EXPR.covers(SyntaxKind::COLUMN_REF));
    assert!(SyntaxKind::EXPR.covers(SyntaxKind::MISSING_EXPR));
    assert!(!SyntaxKind::EXPR.covers(SyntaxKind::QUALIFIED_NAME));
    assert!(SyntaxKind::GROUPING_ELEMENT.covers(SyntaxKind::BIN_EXPR));
    assert!(SyntaxKind::GROUPING_ELEMENT.covers(SyntaxKind::GROUPING_SETS));
    assert!(SyntaxKind::QUERY_BODY.covers(SyntaxKind::SELECT_CORE));
    assert!(SyntaxKind::WHERE_CLAUSE.covers(SyntaxKind::WHERE_CLAUSE));
    assert!(!SyntaxKind::WHERE_CLAUSE.covers(SyntaxKind::HAVING_CLAUSE));
    assert!(!SyntaxKind::EXPR.covers(SyntaxKind::EXPR));
    // Every required child names a node kind or a category, never a token.
    for k in SyntaxKind::ALL {
        for c in required_children(k) {
            assert!(c.is_node() || c.is_category(), "{k:?} requires {c:?}");
            assert_ne!(*c, SyntaxKind::ERROR, "{k:?}");
        }
    }
}

#[test]
fn token_kinds_mirror_the_lexer() {
    let mut seen = BTreeSet::new();
    for k in sql_lexer::TokenKind::all() {
        let s = SyntaxKind::from_token(k);
        assert!(s.is_some(), "{k:?}");
        let s = s.unwrap();
        assert!(s.is_token(), "{k:?}");
        assert!(seen.insert(s), "{k:?} shares {s:?}");
    }
    // The lexer kinds are the token kinds but the three the parser adds.
    let parser_only = [SyntaxKind::TOMBSTONE, SyntaxKind::EOF, SyntaxKind::IDENT];
    let tokens: BTreeSet<SyntaxKind> = SyntaxKind::ALL
        .into_iter()
        .filter(|k| k.is_token() && !parser_only.contains(k))
        .collect();
    assert_eq!(seen, tokens);
}

#[test]
fn kinds_fit_the_token_set_width() {
    assert!(SyntaxKind::LAST_TOKEN as u16 <= 255);
    for (i, k) in SyntaxKind::ALL.iter().enumerate() {
        assert_eq!(*k as usize, i);
        assert_eq!(SyntaxKind::from_raw(i as u16), Some(*k));
        // Exactly one of token, node, category.
        let roles = [k.is_token(), k.is_node(), k.is_category()];
        assert_eq!(roles.iter().filter(|r| **r).count(), 1, "{k:?}");
    }
    assert_eq!(SyntaxKind::from_raw(SyntaxKind::ALL.len() as u16), None);
}
