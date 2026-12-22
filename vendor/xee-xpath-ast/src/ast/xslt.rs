// XmlCraft patch: what XmlCraft's XSLT compiler (`vendor/xee-xslt-compiler`) changes in the XPath expressions of a stylesheet
// before it compiles them.

use std::collections::HashMap;

use super::ast_core as ast;
use super::visitor::{visit, AstVisitor};
use crate::span::Spanned;
use crate::{Name, FN_NAMESPACE};
use ibig::IBig;
use xot::xmlname::NameStrInfo;

/// What [`rewrite_for_xslt`] found.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct XsltRewrite {
    /// The name of a function of the engine's own (`fn:xmlcraft-…`) the expression calls or names, which a stylesheet may not.
    pub hidden: Option<String>,
}

/// The stylesheet's functions: (namespace, local name, arity) to the number of the compiled function.
pub type XsltFunctions = HashMap<(String, String, usize), usize>;

/// Make the expression one the engine runs, and say whether it names a hidden engine function:
///
/// * `current()` (XSLT 3.0 §20.4.1) is the variable `current`, which the compiler binds to the item that is the context item
///   outside the expression;
/// * `key()`, `current-group()` and `current-grouping-key()` are the engine's run-time helpers;
/// * a call of (or reference to) a stylesheet function is a call of the compiled function.
pub fn rewrite_for_xslt(xpath: &mut ast::XPath, current: &Name, functions: &XsltFunctions) -> XsltRewrite {
    let mut rewriter = Rewriter { current: current.clone(), functions, found: XsltRewrite::default() };
    rewriter.visit_xpath(xpath);
    rewriter.found
}

struct Rewriter<'a> {
    current: Name,
    functions: &'a XsltFunctions,
    found: XsltRewrite,
}

fn is_hidden(name: &Name) -> bool {
    name.namespace() == FN_NAMESPACE && name.local_name().starts_with("xmlcraft-")
}

fn helper(local: &str) -> Name {
    Name::new(local.to_string(), FN_NAMESPACE.to_string(), String::new())
}

impl Rewriter<'_> {
    fn function(&self, name: &Name, arity: usize) -> Option<usize> {
        if self.functions.is_empty() {
            return None;
        }
        self.functions.get(&(name.namespace().to_string(), name.local_name().to_string(), arity)).copied()
    }
}

/// The primary expression as a whole argument. (A macro: the span's type has no name here.)
macro_rules! expression {
    ($primary:expr, $span:expr) => {{
        let step = ast::StepExpr::PrimaryExpr(Spanned::new($primary, $span));
        ast::ExprSingle::Path(ast::PathExpr { steps: vec![Spanned::new(step, $span)] })
    }};
}

/// A call of the engine's function that gives compiled function number `k` of the stylesheet.
macro_rules! compiled_function {
    ($k:expr, $span:expr) => {{
        let literal = ast::PrimaryExpr::Literal(ast::Literal::Integer(IBig::from($k)));
        ast::PrimaryExpr::FunctionCall(ast::FunctionCall {
            name: Spanned::new(helper("xmlcraft-xslt-template"), $span),
            arguments: vec![Spanned::new(expression!(literal, $span), $span)],
        })
    }};
}

impl AstVisitor for Rewriter<'_> {
    fn visit_primary_expr(&mut self, expr: &mut ast::PrimaryExprS) {
        // What the node inside names, before its arguments are rewritten.
        let call = match &expr.value {
            ast::PrimaryExpr::FunctionCall(call) => Some((call.name.value.clone(), call.arguments.len(), false)),
            ast::PrimaryExpr::NamedFunctionRef(reference) => Some((reference.name.value.clone(), usize::from(reference.arity), true)),
            _ => None,
        };
        let Some((name, arity, reference)) = call else { return visit::visit_primary_expr(self, expr) };
        let standard = name.namespace() == FN_NAMESPACE;
        if standard && !reference && arity == 0 && name.local_name() == "current" {
            expr.value = ast::PrimaryExpr::VarRef(self.current.clone());
            return;
        }
        visit::visit_primary_expr(self, expr);
        let span = expr.span;
        if standard {
            let ast::PrimaryExpr::FunctionCall(call) = &mut expr.value else { return };
            let renamed = match (name.local_name(), arity) {
                ("key", 2 | 3) => "xmlcraft-xslt-key",
                ("current-group", 0) => "xmlcraft-xslt-current-group",
                ("current-grouping-key", 0) => "xmlcraft-xslt-current-grouping-key",
                _ => return,
            };
            call.name.value = helper(renamed);
            // `key` with two arguments looks in the whole document of the context item: `root(.)`.
            if name.local_name() == "key" && arity == 2 {
                let context = expression!(ast::PrimaryExpr::ContextItem, span);
                let root = ast::PrimaryExpr::FunctionCall(ast::FunctionCall {
                    name: Spanned::new(Name::new("root".to_string(), FN_NAMESPACE.to_string(), String::new()), span),
                    arguments: vec![Spanned::new(context, span)],
                });
                call.arguments.push(Spanned::new(expression!(root, span), span));
            }
            return;
        }
        let Some(k) = self.function(&name, arity) else { return };
        if reference {
            expr.value = compiled_function!(k, span);
            return;
        }
        let ast::PrimaryExpr::FunctionCall(call) = &mut expr.value else { return };
        let arguments = std::mem::take(&mut call.arguments);
        let step = ast::StepExpr::PostfixExpr {
            primary: Spanned::new(compiled_function!(k, span), span),
            postfixes: vec![ast::Postfix::ArgumentList(arguments)],
        };
        let path = ast::ExprSingle::Path(ast::PathExpr { steps: vec![Spanned::new(step, span)] });
        expr.value = ast::PrimaryExpr::Expr(Spanned::new(Some(ast::Expr(vec![Spanned::new(path, span)])), span));
    }

    fn visit_function_name(&mut self, name: &mut ast::Name) {
        if is_hidden(name) && self.found.hidden.is_none() {
            self.found.hidden = Some(name.local_name().to_string());
        }
    }
}
