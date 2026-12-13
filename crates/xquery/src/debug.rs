//! The XQuery debugger: a query run on a session's thread with the debugger's hook (`xmlcraft_query::debug`, see
//! [`xmlcraft_query::debug::Debugger::start_program`]). The stops are places in the query; the call stack lists the declared
//! functions running with their arguments; the variables are the parameters, the `for`, `let`, `some` and `every` variables in scope
//! and the variables read; the context item is the document's (or a path's item); the output so far is the result being built.
//!
//! A query that does not compile is an error at once; a document that cannot be read and a run that fails end the session with that
//! result. The session's limit stops runaway loops, and the engine's bound on the depth of calls runaway recursion.

use xmlcraft_query::debug::{Debugger, ProgramJob, Session, Settings};

use crate::inspect::inspect;
use crate::{Options, QueryError, compile_query, describe_result, documents_of, dynamic_context, fix_result_prefixes, run_error};

/// Start debugging `query`, with the document `context` (XML text) as its context item when there is one. The breakpoints of
/// `settings` are byte offsets in the query.
pub fn debug(query: &str, context: Option<&str>, options: &Options, settings: Settings) -> Result<Session, QueryError> {
    // (Compiled here to say at once that it does not compile, and again on the session's thread, which runs it.)
    let compiled = compile_query(query, context.is_some(), options)?.simple()?;
    let (info, _) = inspect(&compiled.module, &compiled.program, query);
    let (query_text, xml, options) = (query.to_owned(), context.map(str::to_owned), options.clone());
    let job: ProgramJob = Box::new(move |start| {
        let compiled = compile_query(&query_text, xml.is_some(), &options)?.simple()?;
        let (mut documents, root) = documents_of(xml.as_deref(), &options)?;
        let builder = dynamic_context(&compiled, &documents, root);
        let dynamic = builder.build();
        start(&compiled.program, root, &mut |hook| match compiled.program.runnable(&dynamic).many_with_hook(documents.xot_mut(), hook) {
            Ok(sequence) => {
                fix_result_prefixes(&sequence, &mut documents, root);
                Ok(describe_result(&sequence, &compiled.program, &documents, xml.as_deref(), root, &options))
            }
            Err(e) => Err(run_error(&e)),
        });
        Ok(())
    });
    Debugger::start_program(context, query, info, settings, job)
}
