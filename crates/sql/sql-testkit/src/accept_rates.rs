//! ## m5-t19: the bucket arithmetic of the PostgreSQL accept/reject and kind differential (Task
//! 19; R-M5-6, R-M5-10, E5), kept apart from `differential::accept` (feature `differential`)
//! so its unit test runs in every build without libpg_query.
//!
//! Every statement of a corpus gets a [`Verdict`] (our Strict parse against libpg_query's raw
//! parse) and a [`Scope`]:
//!
//! - **not comparable**: the two parsers cannot be given the same text (a psql variable, which
//!   psql substitutes before the server sees the text), or libpg_query gave no verdict (a limit
//!   of the oracle's guard, an abort of its assertion-checking build, C-M5-4, or a text it
//!   reads as other than one statement);
//! - **supported**: libpg_query's top-level node is a `[[supported]]` row of
//!   `corpus/differential/pg_supported_kinds.toml` (R-M5-10); when libpg_query rejects the
//!   text, the node our statement rule answered stands for it (an accepted statement is never
//!   out of scope: a statement we accept always counts somewhere, see [`Tally::kind_checked`]);
//! - **unsupported**: everything else (an `[[also_accepted]]` pair included), excluded from the
//!   98 % only.
//!
//! `rate_supported = (agree-accept + agree-reject) / supported` (the gate is ≥ 980 ‰), reported
//! with the supported denominator; `rate_all = (agree-accept + agree-reject) / every
//! statement` (not-comparable ones count as not agreeing, as M3's all-statements rate does).

/// Our Strict verdict against libpg_query's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Verdict {
    AgreeAccept,
    AgreeReject,
    /// The dangerous bucket: Strict accepts what the server's grammar refuses.
    WeAcceptTheyReject,
    WeRejectTheyAccept,
}

/// Why a statement is not comparable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NotComparable {
    /// The statement holds a psql variable (`:name`, `:'name'`, `:"name"`, `:{?name}`): psql
    /// substitutes it before the server, or the classifier, sees the text.
    ClientVariable,
    /// libpg_query's guard refused the text (bracket depth, size, a NUL byte) or prost could not
    /// decode its tree: a limit, not a verdict (the classifier answers `TooComplex`).
    OracleLimit,
    /// libpg_query's assertion-checking build aborted its process on the text (C-M5-4: debug
    /// builds only; the differential runs it in a child process).
    OracleAborted,
    /// libpg_query reads the text as no statement or as several (our split cut otherwise).
    StatementCount,
}

impl NotComparable {
    /// The reason's name in a listing.
    pub fn name(self) -> &'static str {
        match self {
            NotComparable::ClientVariable => "client-variable",
            NotComparable::OracleLimit => "oracle-limit",
            NotComparable::OracleAborted => "oracle-aborted",
            NotComparable::StatementCount => "statement-count",
        }
    }
}

/// What a statement counts toward.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scope {
    Supported,
    /// Outside R-M5-10's list; `also_accepted`: an `[[also_accepted]]` pair.
    Unsupported {
        also_accepted: bool,
    },
    NotComparable(NotComparable),
}

/// One statement's place in the arithmetic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Counted {
    pub scope: Scope,
    /// `None` exactly when the scope is not comparable.
    pub verdict: Option<Verdict>,
    /// For an agree-accept statement: whether the kinds agree (the TOML pair, the folded
    /// sub-kind, the statements at any depth, R-M5-6/E5).
    pub kinds_agree: Option<bool>,
}

/// The counts of a run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tally {
    pub statements: usize,
    pub supported: usize,
    pub supported_agree: usize,
    pub unsupported: usize,
    pub also_accepted: usize,
    pub not_comparable: usize,
    /// Over every comparable statement, supported or not.
    pub agree_accept: usize,
    pub agree_reject: usize,
    pub we_accept_they_reject: usize,
    pub we_reject_they_accept: usize,
    /// Agree-accept statements whose kinds were compared (every one) and those that agree.
    pub kind_checked: usize,
    pub kind_agreed: usize,
}

impl Tally {
    /// Adds one statement.
    pub fn add(&mut self, c: Counted) {
        self.statements += 1;
        match c.scope {
            Scope::NotComparable(_) => {
                self.not_comparable += 1;
                return;
            }
            Scope::Supported => self.supported += 1,
            Scope::Unsupported { also_accepted } => {
                self.unsupported += 1;
                self.also_accepted += usize::from(also_accepted);
            }
        }
        let Some(v) = c.verdict else { return };
        let agrees = matches!(v, Verdict::AgreeAccept | Verdict::AgreeReject);
        if agrees && c.scope == Scope::Supported {
            self.supported_agree += 1;
        }
        match v {
            Verdict::AgreeAccept => {
                self.agree_accept += 1;
                self.kind_checked += 1;
                self.kind_agreed += usize::from(c.kinds_agree == Some(true));
            }
            Verdict::AgreeReject => self.agree_reject += 1,
            Verdict::WeAcceptTheyReject => self.we_accept_they_reject += 1,
            Verdict::WeRejectTheyAccept => self.we_reject_they_accept += 1,
        }
    }

    /// Adds every count of `o`.
    pub fn absorb(&mut self, o: &Tally) {
        self.statements += o.statements;
        self.supported += o.supported;
        self.supported_agree += o.supported_agree;
        self.unsupported += o.unsupported;
        self.also_accepted += o.also_accepted;
        self.not_comparable += o.not_comparable;
        self.agree_accept += o.agree_accept;
        self.agree_reject += o.agree_reject;
        self.we_accept_they_reject += o.we_accept_they_reject;
        self.we_reject_they_accept += o.we_reject_they_accept;
        self.kind_checked += o.kind_checked;
        self.kind_agreed += o.kind_agreed;
    }

    /// `(agree-accept + agree-reject) / supported` in per mille, rounded down; 1000 with no
    /// supported statement.
    pub fn rate_supported_permille(&self) -> u64 {
        permille(self.supported_agree, self.supported)
    }

    /// `(agree-accept + agree-reject) / every statement` in per mille, rounded down.
    pub fn rate_all_permille(&self) -> u64 {
        permille(self.agree_accept + self.agree_reject, self.statements)
    }

    /// The kind agreement over every agree-accept statement in per mille, rounded down.
    pub fn kind_agreement_permille(&self) -> u64 {
        permille(self.kind_agreed, self.kind_checked)
    }

    /// The counts and the three rates on one line, the supported denominator named.
    pub fn summary(&self) -> String {
        format!(
            "{} statements: supported denominator {} (agree {}), unsupported {} (also accepted \
             {}), not comparable {}; agree-accept {}, agree-reject {}, we-accept-they-reject {}, \
             we-reject-they-accept {}; rate_supported {} per mille, rate_all {} per mille, kind \
             agreement {}/{} ({} per mille)",
            self.statements,
            self.supported,
            self.supported_agree,
            self.unsupported,
            self.also_accepted,
            self.not_comparable,
            self.agree_accept,
            self.agree_reject,
            self.we_accept_they_reject,
            self.we_reject_they_accept,
            self.rate_supported_permille(),
            self.rate_all_permille(),
            self.kind_agreed,
            self.kind_checked,
            self.kind_agreement_permille(),
        )
    }
}

fn permille(n: usize, d: usize) -> u64 {
    if d == 0 {
        return 1000;
    }
    (n as u128 * 1000 / d as u128) as u64
}
