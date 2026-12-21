// XmlCraft patch: what XmlCraft's XSLT compiler (`vendor/xee-xslt-compiler`) changes in the XPath expressions of a stylesheet
// before it compiles them.

use super::ast_core as ast;
use super::visitor::{visit, AstVisitor};
use crate::{Name, FN_NAMESPACE};
use xot::xmlname::NameStrInfo;

/// What [`rewrite_for_xslt`] found.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct XsltRewrite {
    /// The name of a function of the engine's own (`fn:xmlcraft-…`) the expression calls or names, which a stylesheet may not.
    pub hidden: Option<String>,
}

/// Replace each call `current()` (XSLT 3.0 §20.4.1) with a reference to the variable `current`, which the compiler binds to the
/// item that is the context item outside the expression, and say whether the expression names a hidden engine function.
pub fn rewrite_for_xslt(xpath: &mut ast::XPath, current: &Name) -> XsltRewrite {
    let mut rewriter = Rewriter { current: current.clone(), found: XsltRewrite::default() };
    rewriter.visit_xpath(xpath);
    rewriter.found
}

struct Rewriter {
    current: Name,
    found: XsltRewrite,
}

fn is_hidden(name: &Name) -> bool {
    name.namespace() == FN_NAMESPACE && name.local_name().starts_with("xmlcraft-")
}

impl AstVisitor for Rewriter {
    fn visit_primary_expr(&mut self, expr: &mut ast::PrimaryExprS) {
        if let ast::PrimaryExpr::FunctionCall(call) = &expr.value {
            if call.arguments.is_empty()
                && call.name.value.local_name() == "current"
                && call.name.value.namespace() == FN_NAMESPACE
            {
                expr.value = ast::PrimaryExpr::VarRef(self.current.clone());
                return;
            }
        }
        visit::visit_primary_expr(self, expr)
    }

    fn visit_function_name(&mut self, name: &mut ast::Name) {
        if is_hidden(name) && self.found.hidden.is_none() {
            self.found.hidden = Some(name.local_name().to_string());
        }
    }
}
