// XmlCraft patch: the run-time support of `xsl:iterate` (XSLT 3.0 §7). The compiler makes the content a function of the item, its
// position, the number of items and the loop's parameters; this calls it for each item, with what `xsl:next-iteration` set last,
// until there are no more or `xsl:break` stops it.

use ibig::IBig;
use xee_xpath_macros::xpath_fn;

use crate::error;
use crate::function::{self, StaticFunctionDescription};
use crate::interpreter::Interpreter;
use crate::sequence;
use crate::wrap_xpath_fn;

/// The most `xsl:iterate` loops inside one another.
const MAX_LOOPS: usize = 10_000;

/// One loop being run.
#[derive(Default)]
pub(crate) struct Iteration {
    /// The parameters (by number) the next item starts with.
    next: Vec<(usize, sequence::Sequence)>,
    stop: bool,
}

fn run(
    interpreter: &mut Interpreter,
    items: &sequence::Sequence,
    body: &function::Function,
    completion: &function::Function,
    mut values: Vec<sequence::Sequence>,
) -> error::Result<sequence::Sequence> {
    let mut result: Vec<sequence::Item> = Vec::new();
    let items: Vec<sequence::Item> = items.iter().collect();
    let last = sequence::Sequence::from(sequence::Item::from(IBig::from(items.len())));
    let mut stopped = false;
    for (index, item) in items.into_iter().enumerate() {
        let position = sequence::Sequence::from(sequence::Item::from(IBig::from(index.saturating_add(1))));
        let mut arguments = vec![item.into(), position, last.clone()];
        arguments.extend(values.iter().cloned());
        let value = interpreter.call_function_with_arguments(body, &arguments)?;
        for item in value.iter() {
            crate::limits::built(1, 0)?;
            result.push(item);
        }
        let Some(state) = interpreter.xslt.iterations.last_mut() else { return Err(error::Error::XPTY0004) };
        for (number, value) in std::mem::take(&mut state.next) {
            if let Some(slot) = values.get_mut(number) {
                *slot = value;
            }
        }
        if state.stop {
            stopped = true;
            break;
        }
    }
    if !stopped {
        result.extend(interpreter.call_function_with_arguments(completion, &values)?.iter());
    }
    Ok(result.into())
}

#[xpath_fn("fn:xmlcraft-xslt-iterate($items as item()*, $body as item(), $completion as item(), $initial as array(*)) as item()*")]
fn xmlcraft_xslt_iterate(
    interpreter: &mut Interpreter,
    items: &sequence::Sequence,
    body: sequence::Item,
    completion: sequence::Item,
    initial: function::Array,
) -> error::Result<sequence::Sequence> {
    if interpreter.xslt.iterations.len() >= MAX_LOOPS {
        return Err(error::Error::StackOverflow);
    }
    let (body, completion) = (body.to_function()?, completion.to_function()?);
    let values = initial.iter().cloned().collect();
    interpreter.xslt.iterations.push(Iteration::default());
    let done = run(interpreter, items, &body, &completion, values);
    interpreter.xslt.iterations.pop();
    done
}

#[xpath_fn("fn:xmlcraft-xslt-next-iteration($which as item()*, $values as array(*)) as item()*")]
fn xmlcraft_xslt_next_iteration(
    interpreter: &mut Interpreter,
    which: &sequence::Sequence,
    values: function::Array,
) -> error::Result<sequence::Sequence> {
    let which: Vec<usize> = which
        .iter()
        .map(|item| {
            let number: IBig = item.to_atomic()?.try_into()?;
            usize::try_from(&number).map_err(|_| error::Error::XPTY0004)
        })
        .collect::<error::Result<_>>()?;
    let state = interpreter.xslt.iterations.last_mut().ok_or(error::Error::XPTY0004)?;
    for (number, value) in which.into_iter().zip(values.iter()) {
        state.next.push((number, value.clone()));
    }
    Ok(sequence::Sequence::default())
}

#[xpath_fn("fn:xmlcraft-xslt-break() as item()*")]
fn xmlcraft_xslt_break(interpreter: &mut Interpreter) -> error::Result<sequence::Sequence> {
    interpreter.xslt.iterations.last_mut().ok_or(error::Error::XPTY0004)?.stop = true;
    Ok(sequence::Sequence::default())
}

pub(crate) fn static_function_descriptions() -> Vec<StaticFunctionDescription> {
    vec![
        wrap_xpath_fn!(xmlcraft_xslt_iterate),
        wrap_xpath_fn!(xmlcraft_xslt_next_iteration),
        wrap_xpath_fn!(xmlcraft_xslt_break),
    ]
}
