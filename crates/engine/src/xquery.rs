//! Running an XQuery on a worker thread: what the Query tool's XQuery tab waits for, so that a long query never stops the window.
//! The run itself is [`xmlcraft_xquery::evaluate`], [`xmlcraft_xquery::profile`] when a profile is asked for, or
//! [`xmlcraft_xquery::update`] for an updating query (its changes as edits of the document's text, previewed before they are
//! applied).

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
    /// Run the query with the profiler (`xmlcraft_xquery::profile`): the outcome has the profile, and its result is the run's.
    pub profile: bool,
    /// Run an updating query (`xmlcraft_xquery::update`): the outcome has its changes, and its result is the query's value.
    pub update: bool,
}

/// What came of a request.
#[derive(Clone, Debug)]
pub struct XQueryOutcome {
    pub serial: u64,
    pub result: Result<Outcome, QueryError>,
    /// The profile, when one was asked for.
    pub profile: Option<Box<XqueryProfile>>,
    /// The changes of an updating query, when they were asked for.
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
    if job.profile {
        // (The profiler catches a panic of the engine itself.)
        // (The job's step budget bounds the profiled run too, within the profiler's own limit.)
        let limits = Limits { max_instructions: job.options.max_steps.min(Limits::default().max_instructions), max_millis: Some(60_000) };
        let p = xmlcraft_xquery::profile(&job.query, job.context.as_deref(), &job.options, &limits);
        let result = p.profile.result.clone().map(|result| Outcome { result, serialized: None });
        return XQueryOutcome { serial, result, profile: Some(Box::new(p)), update: None };
    }
    if job.update {
        return match crate::guard(|| xmlcraft_xquery::update(&job.query, job.context.as_deref(), &job.options)) {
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
        let job = |serial, profile| XQueryJob {
            serial,
            query: "declare function local:twice($x) { $x * 2 }; for $i in 1 to 3 return local:twice($i)".into(),
            context: None,
            options: Options::default(),
            profile,
            update: false,
        };
        runner.submit(job(1, true));
        runner.submit(job(2, false));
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
            profile: true,
            update: false,
        });
        let outcomes = runner.poll();
        let p = outcomes[0].profile.as_ref().expect("a profile");
        assert!(p.profile.stopped, "stopped at the job's budget");
        assert!(p.profile.instructions <= 10_000, "{}", p.profile.instructions);
        assert!(outcomes[0].result.is_err());
    }

    #[test]
    fn an_updating_query_gives_its_changes_when_asked_for_them() {
        let runner = XQueryRunner::inline();
        let job = |serial, update| XQueryJob {
            serial,
            query: "rename node /r/a as 'b'".into(),
            context: Some("<r><a/></r>".into()),
            options: Options::default(),
            profile: false,
            update,
        };
        runner.submit(job(1, true));
        runner.submit(job(2, false));
        let outcomes = runner.poll();
        let u = outcomes[0].update.as_ref().expect("the changes");
        assert_eq!(u.text.as_deref(), Some("<r><b/></r>"));
        assert_eq!(u.edits.len(), 1);
        assert!(outcomes[0].result.is_ok());
        assert!(outcomes[1].update.is_none(), "none unless asked for");
        assert_eq!(outcomes[1].result.as_ref().map_err(|e| e.code.as_str()).err(), Some("XMLC0007"), "an updating query is not run");
    }
}
