use xee_xpath_ast::ast;

use xee_interpreter::interpreter::instruction::{
    encode_instruction, instruction_size, Instruction,
};
use xee_interpreter::{context, error, function, interpreter, sequence, span, xml};

use crate::ir;

#[must_use]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct ForwardJumpRef(usize);

#[must_use]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct BackwardJumpRef(usize);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum JumpCondition {
    Always,
    True,
    False,
}
pub struct FunctionBuilder<'a> {
    program: &'a mut interpreter::Program,
    compiled: Vec<u8>,
    spans: Vec<span::SourceSpan>,
    constants: Vec<sequence::Sequence>,
    steps: Vec<xml::Step>,
    cast_types: Vec<function::CastType>,
    sequence_types: Vec<ast::SequenceType>,
    closure_names: Vec<ir::Name>,
    // XmlCraft patch: a table outgrew the 16 bits of its index, or a jump the
    // 32 bits of its displacement (#220). The builder carries on with index 0
    // and `finish` returns the error; these panicked.
    too_large: bool,
}

impl<'a> FunctionBuilder<'a> {
    pub fn new(program: &'a mut interpreter::Program) -> Self {
        FunctionBuilder {
            program,
            compiled: Vec::new(),
            spans: Vec::new(),
            constants: Vec::new(),
            steps: Vec::new(),
            cast_types: Vec::new(),
            sequence_types: Vec::new(),
            closure_names: Vec::new(),
            too_large: false,
        }
    }

    pub(crate) fn static_context(&self) -> &context::StaticContext {
        self.program.static_context()
    }

    pub(crate) fn emit(&mut self, instruction: Instruction, span: span::SourceSpan) {
        for _ in 0..instruction_size(&instruction) {
            self.spans.push(span);
        }
        encode_instruction(instruction, &mut self.compiled);
    }

    /// XmlCraft patch: `id` as the index of a table entry, or 0 (and the
    /// function too large) past 16 bits.
    fn table_index(&mut self, id: usize) -> usize {
        if id > (u16::MAX as usize) {
            self.too_large = true;
            0
        } else {
            id
        }
    }

    /// XmlCraft patch: the error of a function that grew too large, if it did.
    pub(crate) fn check(&self, span: span::SourceSpan) -> error::SpannedResult<()> {
        if self.too_large {
            Err(error::Error::XPDY0130ProgramTooLarge.with_span(span))
        } else {
            Ok(())
        }
    }

    pub(crate) fn emit_constant(&mut self, constant: sequence::Sequence, span: span::SourceSpan) {
        let constant_id = self.constants.len();
        self.constants.push(constant);
        let constant_id = self.table_index(constant_id);
        self.emit(Instruction::Const(constant_id as u16), span);
    }

    pub(crate) fn add_closure_name(&mut self, name: &ir::Name) -> usize {
        let found = self.closure_names.iter().position(|n| n == name);
        if let Some(index) = found {
            return index;
        }
        let index = self.closure_names.len();
        self.closure_names.push(name.clone());
        self.table_index(index)
    }

    pub(crate) fn add_step(&mut self, step: xml::Step) -> usize {
        let step_id = self.steps.len();
        self.steps.push(step);
        self.table_index(step_id)
    }

    pub(crate) fn add_cast_type(&mut self, cast_type: function::CastType) -> usize {
        let cast_type_id = self.cast_types.len();
        self.cast_types.push(cast_type);
        self.table_index(cast_type_id)
    }

    pub(crate) fn add_sequence_type(&mut self, sequence_type: ast::SequenceType) -> usize {
        let sequence_type_id = self.sequence_types.len();
        self.sequence_types.push(sequence_type);
        self.table_index(sequence_type_id)
    }

    pub(crate) fn loop_start(&self) -> BackwardJumpRef {
        BackwardJumpRef(self.compiled.len())
    }

    pub(crate) fn emit_jump_backward(
        &mut self,
        jump_ref: BackwardJumpRef,
        condition: JumpCondition,
        span: span::SourceSpan,
    ) {
        // XmlCraft patch: 32-bit displacements, checked (#220). The size of
        // the jump instruction itself is included.
        let jump_size = instruction_size(&Instruction::Jump(0));
        let current = self.compiled.len().saturating_add(jump_size);
        let displacement = current
            .checked_sub(jump_ref.0)
            .and_then(|offset| i32::try_from(offset).ok())
            .map(|offset| -offset);
        let displacement = displacement.unwrap_or_else(|| {
            self.too_large = true;
            0
        });

        match condition {
            JumpCondition::True => self.emit(Instruction::JumpIfTrue(displacement), span),
            JumpCondition::False => self.emit(Instruction::JumpIfFalse(displacement), span),
            JumpCondition::Always => self.emit(Instruction::Jump(displacement), span),
        }
    }

    pub(crate) fn emit_jump_forward(
        &mut self,
        condition: JumpCondition,
        span: span::SourceSpan,
    ) -> ForwardJumpRef {
        let index = self.compiled.len();
        match condition {
            JumpCondition::True => self.emit(Instruction::JumpIfTrue(0), span),
            JumpCondition::False => self.emit(Instruction::JumpIfFalse(0), span),
            JumpCondition::Always => self.emit(Instruction::Jump(0), span),
        }
        ForwardJumpRef(index)
    }

    pub(crate) fn patch_jump(&mut self, jump_ref: ForwardJumpRef) {
        // XmlCraft patch: a 32-bit displacement, checked, written without
        // indexing (#220).
        let jump_size = instruction_size(&Instruction::Jump(0));
        let current = self.compiled.len();
        let displacement = current
            .checked_sub(jump_ref.0)
            .and_then(|offset| offset.checked_sub(jump_size))
            .and_then(|offset| i32::try_from(offset).ok());
        let start = jump_ref.0.saturating_add(1);
        let end = jump_ref.0.saturating_add(jump_size);
        match (displacement, self.compiled.get_mut(start..end)) {
            (Some(displacement), Some(bytes)) => bytes.copy_from_slice(&displacement.to_le_bytes()),
            _ => self.too_large = true,
        }
    }

    pub(crate) fn finish(
        mut self,
        name: String,
        function_definition: &ir::FunctionDefinition,
        span: span::SourceSpan,
    ) -> error::SpannedResult<function::InlineFunction> {
        if let Some(return_type) = &function_definition.return_type {
            let sequence_type_id = self.add_sequence_type(return_type.clone());
            self.emit(Instruction::ReturnConvert(sequence_type_id as u16), span);
        }
        self.emit(Instruction::Return, span);
        // XmlCraft patch: a function that grew too large is an error (#220).
        self.check(span)?;
        Ok(function::InlineFunction {
            name,
            signature: function_definition.signature(),
            chunk: self.compiled,
            spans: self.spans,
            closure_names: self.closure_names,
            constants: self.constants,
            steps: self.steps,
            cast_types: self.cast_types,
            sequence_types: self.sequence_types,
        })
    }

    pub(crate) fn builder(&mut self) -> FunctionBuilder {
        FunctionBuilder::new(self.program)
    }

    // XmlCraft patch: past 65,536 functions this is an error, not a panic
    // (#220).
    pub(crate) fn add_function(
        &mut self,
        function: function::InlineFunction,
        span: span::SourceSpan,
    ) -> error::SpannedResult<function::InlineFunctionId> {
        self.program
            .add_function(function)
            .map_err(|e| e.with_span(span))
    }
}
