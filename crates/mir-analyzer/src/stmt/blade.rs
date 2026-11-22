//! Blade's `{!! $expr !!}` prints without escaping; in a `.blade.php` file PHP sees it as inline HTML.

use super::StatementsAnalyzer;
use crate::flow_state::FlowState;
use php_ast::owned::StmtKind;

impl StatementsAnalyzer<'_> {
    /// Report request data printed raw by a Blade `{!! … !!}` echo in `html`, which starts at `start`.
    pub(super) fn check_blade_raw_echoes(&mut self, html: &str, start: u32, ctx: &FlowState) {
        if !self.db.taint_analysis() || !self.file.ends_with(".blade.php") {
            return;
        }
        let Some(offset) = self
            .source
            .get(start as usize..)
            .and_then(|rest| rest.find(html))
        else {
            return;
        };
        let base = start as usize + offset;
        for (open, inner, close) in raw_echoes(html) {
            let (inner_start, open_start) = (base + inner.0, base + open);
            // Pad the snippet so the expression keeps its offsets in the file.
            if inner_start < 6 {
                continue;
            }
            let snippet = format!(
                "<?php{}{};",
                " ".repeat(inner_start - 5),
                &html[inner.0..inner.1]
            );
            let parsed = crate::recursion::parse(&snippet);
            if !parsed.errors.is_empty() {
                continue;
            }
            let [stmt] = &parsed.program.stmts[..] else {
                continue;
            };
            let StmtKind::Expression(expr) = &stmt.kind else {
                continue;
            };
            let taint = crate::taint::value_taint(expr, ctx, self.db, &self.file);
            if taint.intersects(crate::taint::Taint::HTML) {
                let span = php_ast::Span::new(open_start as u32, (base + close) as u32);
                self.expr_analyzer(ctx).emit_taint(
                    mir_issues::IssueKind::TaintedHtml,
                    span,
                    expr,
                    crate::taint::Taint::HTML,
                    ctx,
                );
            }
        }
    }
}

/// `(start of "{!!", inner range, end of "!!}")` of each raw echo, skipping `@{!!` escapes.
fn raw_echoes(html: &str) -> Vec<(usize, (usize, usize), usize)> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(pos) = html[from..].find("{!!") {
        let open = from + pos;
        let inner_start = open + 3;
        let Some(len) = html[inner_start..].find("!!}") else {
            break;
        };
        let inner_end = inner_start + len;
        if !html[..open].ends_with('@') && !html[inner_start..inner_end].trim().is_empty() {
            found.push((open, (inner_start, inner_end), inner_end + 3));
        }
        from = inner_end + 3;
    }
    found
}
