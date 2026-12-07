//! Running an XQuery on a worker thread: what the Query tool's XQuery tab waits for, so that a long query never stops the window.
//! The run itself is [`xmlcraft_xquery::profile`] when a profile is asked for; otherwise the worker reads the query with the same
//! options it runs it with, and runs an updating query with [`xmlcraft_xquery::update`] (its changes as edits of the document's
//! text, previewed before they are applied) and any other with [`xmlcraft_xquery::evaluate`].

use xmlcraft_xquery::{Limits, Options, Outcome, QueryError, Update, XqueryProfile};

use crate::worker::Worker;

/// One request: a query, and the text of the document that is its context item (if any).
#[derive(Clone, Debug)]
pub struct XQueryJob {
    /// Told back in the outcome, so that the caller can tell a result it still waits for from one it gave up on.
    pub serial: u64,
    pub query: String,
    pub context: Option<String>,
    pub options: Options,
    pub mode: XQueryMode,
}

/// What a job does with its query.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum XQueryMode {
    /// Run it: an updating query gives its changes (the outcome's `update`, and its value as the result; the options'
    /// serialization is not used), any other query its result.
    #[default]
    Run,
    /// Run it with the profiler (`xmlcraft_xquery::profile`): the outcome has the profile, and its result is the run's (an
    /// updating query is refused, XMLC0007: its changes are not profiled).
    Profile,
}

/// What came of a request.
#[derive(Clone, Debug)]
pub struct XQueryOutcome {
    pub serial: u64,
    pub result: Result<Outcome, QueryError>,
    /// The profile, in the Profile mode.
    pub profile: Option<Box<XqueryProfile>>,
    /// The changes, when the query was updating.
    pub update: Option<Box<Update>>,
}

fn failed(panic: impl std::fmt::Display) -> QueryError {
    log::error!("a query failed: {panic}");
    QueryError {
        phase: xmlcraft_xquery::Phase::Run,
        code: String::new(),
        message: "the query failed (a bug); nothing was changed".to_owned(),
        span: None,
    }
}

fn run(job: XQueryJob) -> XQueryOutcome {
    let serial = job.serial;
    if job.mode == XQueryMode::Profile {
        // (The profiler catches a panic of the engine itself.)
        // (The job's step budget bounds the profiled run too, within the profiler's own limit.)
        let limits = Limits { max_instructions: job.options.max_steps.min(Limits::default().max_instructions), max_millis: Some(60_000) };
        let p = xmlcraft_xquery::profile(&job.query, job.context.as_deref(), &job.options, &limits);
        let result = p.profile.result.clone().map(|result| Outcome { result, serialized: None });
        return XQueryOutcome { serial, result, profile: Some(Box::new(p)), update: None };
    }
    // (Read with the options of the run, so that a prefix the context document binds is the one the run uses. A query that
    // does not read is run, and says why.)
    let updating = matches!(crate::guard(|| xmlcraft_xquery::is_updating(&job.query, &job.options)), Ok(Ok(true)));
    if updating {
        let options = Options { serialize: None, ..job.options };
        return match crate::guard(|| xmlcraft_xquery::update(&job.query, job.context.as_deref(), &options)) {
            Ok(Ok(u)) => {
                XQueryOutcome { serial, result: Ok(Outcome { result: u.result.clone(), serialized: None }), profile: None, update: Some(Box::new(u)) }
            }
            Ok(Err(e)) => XQueryOutcome { serial, result: Err(e), profile: None, update: None },
            Err(panic) => XQueryOutcome { serial, result: Err(failed(panic)), profile: None, update: None },
        };
    }
    let result = match crate::guard(|| xmlcraft_xquery::evaluate(&job.query, job.context.as_deref(), &job.options)) {
        Ok(done) => done,
        Err(panic) => Err(failed(panic)),
    };
    XQueryOutcome { serial, result, profile: None, update: None }
}

/// Runs queries on a worker thread.
pub struct XQueryRunner {
    worker: Worker<XQueryJob, XQueryOutcome>,
}

impl Default for XQueryRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl XQueryRunner {
    pub fn new() -> Self {
        Self { worker: Worker::new("xquery", run) }
    }

    /// A runner with no thread: `submit` runs at once.
    pub fn inline() -> Self {
        Self { worker: Worker::inline(run) }
    }

    pub fn on_done(&self, notify: impl Fn() + Send + Sync + 'static) {
        self.worker.on_done(notify);
    }

    pub fn submit(&self, job: XQueryJob) {
        self.worker.submit(0, job);
    }

    pub fn poll(&self) -> Vec<XQueryOutcome> {
        self.worker.poll().into_iter().map(|(_, outcome)| outcome).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_profile_is_made_when_asked_for_and_its_result_is_the_one_listed() {
        let runner = XQueryRunner::inline();
        let job = |serial, mode| XQueryJob {
            serial,
            query: "declare function local:twice($x) { $x * 2 }; for $i in 1 to 3 return local:twice($i)".into(),
            context: None,
            options: Options::default(),
            mode,
        };
        runner.submit(job(1, XQueryMode::Profile));
        runner.submit(job(2, XQueryMode::Run));
        let outcomes = runner.poll();
        let p = outcomes[0].profile.as_ref().expect("a profile");
        assert_eq!(p.functions[0].cost.calls, 3);
        assert_eq!(outcomes[0].result.as_ref().map(|o| o.result.count), Ok(3), "the profiled run's result");
        assert!(outcomes[1].profile.is_none(), "none unless asked for");
        assert_eq!(outcomes[1].result.as_ref().map(|o| o.result.count), Ok(3));
    }

    #[test]
    fn a_profiled_run_keeps_to_the_jobs_step_budget() {
        let runner = XQueryRunner::inline();
        let options = Options { max_steps: 10_000, ..Options::default() };
        runner.submit(XQueryJob {
            serial: 1,
            query: "count(for $a in 1 to 1000, $b in 1 to 1000 return $a)".into(),
            context: None,
            options,
            mode: XQueryMode::Profile,
        });
        let outcomes = runner.poll();
        let p = outcomes[0].profile.as_ref().expect("a profile");
        assert!(p.profile.stopped, "stopped at the job's budget");
        assert!(p.profile.instructions <= 10_000, "{}", p.profile.instructions);
        assert!(outcomes[0].result.is_err());
    }

    #[test]
    fn an_updating_query_gives_its_changes_and_is_not_profiled() {
        let runner = XQueryRunner::inline();
        let job = |serial, query: &str, context: &str, namespaces: Vec<(String, String)>, mode| XQueryJob {
            serial,
            query: query.into(),
            context: Some(context.into()),
            options: Options { namespaces, serialize: Some(xmlcraft_xquery::Serialization::Xml), ..Options::default() },
            mode,
        };
        runner.submit(job(1, "rename node /r/a as 'b'", "<r><a/></r>", Vec::new(), XQueryMode::Run));
        runner.submit(job(2, "rename node /r/a as 'b'", "<r><a/></r>", Vec::new(), XQueryMode::Profile));
        runner.submit(job(3, "count(/r/a)", "<r><a/></r>", Vec::new(), XQueryMode::Run));
        // (a prefix bound only by the options, as the context document's root binds it for the Query tool)
        let p = vec![("p".to_owned(), "urn:p".to_owned())];
        runner.submit(job(4, "rename node /r/p:a as 'b'", "<r xmlns:p='urn:p'><p:a/></r>", p, XQueryMode::Run));
        let outcomes = runner.poll();
        let u = outcomes[0].update.as_ref().expect("the changes");
        assert_eq!(u.text.as_deref(), Some("<r><b/></r>"));
        assert_eq!(u.edits.len(), 1);
        assert!(outcomes[0].result.is_ok());
        assert!(outcomes[1].update.is_none() && outcomes[1].profile.is_some(), "a profile, no changes");
        assert_eq!(outcomes[1].result.as_ref().map_err(|e| e.code.as_str()).err(), Some("XMLC0007"), "an updating query is not profiled");
        assert!(outcomes[2].update.is_none(), "a simple query has no changes");
        assert_eq!(outcomes[2].result.as_ref().ok().and_then(|o| o.serialized.as_deref()), Some("1"));
        assert_eq!(outcomes[3].update.as_ref().and_then(|u| u.text.as_deref()), Some("<r xmlns:p='urn:p'><b/></r>"));
    }
}
