use core::cmp::max;

use crate::{
    as_kind_data, as_kind_data_mut, as_type_data_mut,
    ast::{Arena, CodeBlock, CodeBlockKind, FenceData, NodeRef},
    parser::{BlockParser, Context, State},
    text,
    text::{Reader as _, Segment},
    util::{
        indent_position_padding, indent_width, is_blank, trim_left_space_length,
        trim_right_space_length,
    },
};

/// [`BlockParser`] for indented code blocks.
#[derive(Debug, Default)]
pub struct IndentedCodeBlockParser {}

impl IndentedCodeBlockParser {
    /// Returns a new [`IndentedCodeBlockParser`].
    pub fn new() -> Self {
        Self::default()
    }
}

impl BlockParser for IndentedCodeBlockParser {
    fn trigger(&self) -> &[u8] {
        &[]
    }

    fn open(
        &self,
        arena: &mut Arena,
        _parent_ref: NodeRef,
        reader: &mut text::BasicReader,
        _ctx: &mut Context,
    ) -> Option<(NodeRef, State)> {
        let (line, segment) = reader.peek_line_bytes()?;
        let (pos, padding) =
            indent_position_padding(line.as_ref(), reader.line_offset(), segment.padding(), 4)?;
        if is_blank(&line) {
            return None;
        }
        let code_block_ref =
            arena.new_node(CodeBlock::new(CodeBlockKind::Indented, text::Value::Empty));
        let mut segment =
            text::Segment::new_with_padding(segment.start() + pos, segment.stop(), padding);
        // if code block line starts with a tab, keep a tab as it is.
        if segment.padding() != 0 {
            segment = preserve_leading_tab_in_code_block(&segment, reader, 0);
        }
        segment = segment.with_force_newline(true);
        as_type_data_mut!(arena, code_block_ref, Block).append_source_line(segment);
        reader.advance_to_eol();
        Some((code_block_ref, State::NO_CHILDREN))
    }

    fn cont(
        &self,
        arena: &mut Arena,
        node_ref: NodeRef,
        reader: &mut text::BasicReader,
        _ctx: &mut Context,
    ) -> Option<State> {
        let (line, mut segment) = reader.peek_line_bytes()?;
        let pos_padding =
            indent_position_padding(line.as_ref(), reader.line_offset(), segment.padding(), 4);
        segment = match pos_padding {
            None if is_blank(&line) => text::Segment::new(segment.stop() - 1, segment.stop()),
            None => return None,
            Some((pos, padding)) => {
                let mut s =
                    text::Segment::new_with_padding(segment.start() + pos, segment.stop(), padding);
                s = s.with_force_newline(true);
                // if code block line starts with a tab, keep a tab as it is.
                if s.padding() != 0 {
                    s = preserve_leading_tab_in_code_block(&s, reader, 0);
                }
                s
            }
        };
        as_type_data_mut!(arena, node_ref, Block).append_source_line(segment);
        reader.advance_to_eol();
        Some(State::NO_CHILDREN)
    }

    fn close(
        &self,
        arena: &mut Arena,
        node_ref: NodeRef,
        reader: &mut text::BasicReader,
        _ctx: &mut Context,
    ) {
        let block = as_type_data_mut!(arena, node_ref, Block);

        // trim trailing blank lines
        let mut lines = block.take_source();
        let mut length = lines.len() - 1;
        let source = reader.source();
        while length != 0 {
            if lines[length].is_blank(source) {
                length -= 1;
            } else {
                break;
            }
        }
        lines.truncate(length + 1);
        as_kind_data_mut!(arena, node_ref, CodeBlock).set_value(lines);
    }

    fn can_accept_indented_line(&self) -> bool {
        true
    }
}

/// [`BlockParser`] for fenced code blocks.
#[derive(Debug, Default)]
pub struct FencedCodeBlockParser {}

impl FencedCodeBlockParser {
    /// Returns a new [`FencedCodeBlockParser`].
    pub fn new() -> Self {
        Self::default()
    }
}

impl BlockParser for FencedCodeBlockParser {
    fn trigger(&self) -> &[u8] {
        b"~`"
    }

    fn open(
        &self,
        arena: &mut Arena,
        _parent_ref: NodeRef,
        reader: &mut text::BasicReader,
        ctx: &mut Context,
    ) -> Option<(NodeRef, State)> {
        let (line, segment) = reader.peek_line_bytes()?;
        let pos = ctx.block_offset()?;
        let mut fdata = FenceData {
            indent: pos,
            char: line[pos],
            length: 0,
        };
        let mut i = pos;
        while i < line.len() && line[i] == fdata.char {
            i += 1;
        }
        fdata.length = i - pos;
        if fdata.length < 3 {
            return None;
        }
        let mut info: Option<text::Value> = None;
        if i < line.len() - 1 {
            let rest = &line[i..];
            let left = trim_left_space_length(rest);
            let right = trim_right_space_length(rest);
            if left < rest.len() - right {
                let info_start = segment.start() - segment.padding() + i + left;
                let info_stop = segment.stop() - right;
                let value = &rest[left..rest.len() - right];
                if fdata.char == b'`' && memchr::memchr(b'`', value).is_some() {
                    return None;
                } else if info_start != info_stop {
                    info = Some(text::Value::from_segment(
                        Segment::new(info_start, info_stop),
                        reader.decoder(),
                    ));
                }
            }
        }
        let node_ref = arena.new_node(CodeBlock::new(
            CodeBlockKind::Fenced,
            info.unwrap_or(text::Value::Empty),
        ));
        as_kind_data_mut!(arena, node_ref, CodeBlock).set_fence_data(fdata);
        Some((node_ref, State::NO_CHILDREN))
    }

    fn cont(
        &self,
        arena: &mut Arena,
        node_ref: NodeRef,
        reader: &mut text::BasicReader,
        _ctx: &mut Context,
    ) -> Option<State> {
        let (line, segment) = reader.peek_line_bytes()?;
        let fdata = as_kind_data!(arena, node_ref, CodeBlock)
            .fence_data()
            .unwrap();
        let first = line.first().copied().unwrap_or(b'\n');
        let has_indent = first == b' ' || first == b'\t';
        if has_indent {
            let (w, pos) = indent_width(&line, reader.line_offset());
            if w < 4 {
                let mut i = pos;
                while i < line.len() && line[i] == fdata.char {
                    i += 1;
                }
                let length = i - pos;
                if length >= fdata.length && is_blank(&line[i..]) {
                    reader.advance_to_eol();
                    return None;
                }
            }
        } else if first == fdata.char {
            let mut i = 0;
            while i < line.len() && line[i] == fdata.char {
                i += 1;
            }
            if i >= fdata.length && is_blank(&line[i..]) {
                reader.advance_to_eol();
                return None;
            }
        }
        let (pos, padding) = if !has_indent && fdata.indent == 0 {
            (0, segment.padding())
        } else {
            indent_position_padding(&line, reader.line_offset(), segment.padding(), fdata.indent)
                .or_else(|| {
                    Some((
                        max(0usize, indent_width(&line, 0).1 - segment.padding()),
                        0usize,
                    ))
                })?
        };
        let mut seg: Segment = (segment.start() + pos, segment.stop(), padding).into();
        seg = seg.with_force_newline(true);
        // if code block line starts with a tab, keep a tab as it is.
        if padding != 0 {
            seg = preserve_leading_tab_in_code_block(&seg, reader, 0);
        }
        as_type_data_mut!(arena, node_ref, Block).append_source_line(seg);
        reader.advance_to_eol();
        Some(State::NO_CHILDREN)
    }

    fn close(
        &self,
        arena: &mut Arena,
        node_ref: NodeRef,
        _reader: &mut text::BasicReader,
        _ctx: &mut Context,
    ) {
        let lines = as_type_data_mut!(arena, node_ref, Block).take_source();
        as_kind_data_mut!(arena, node_ref, CodeBlock).set_value(lines);
    }

    fn can_interrupt_paragraph(&self) -> bool {
        true
    }
}

fn preserve_leading_tab_in_code_block(
    segment: &text::Segment,
    reader: &mut text::BasicReader,
    indent: usize,
) -> text::Segment {
    let offset_with_padding = reader.line_offset() + indent;
    let (sl, ss) = reader.position();
    reader.set_position(sl, text::Segment::new(ss.start() - 1, ss.stop()));
    if offset_with_padding == reader.line_offset() {
        let new_segment = segment.with_padding(0).with_start(segment.start() - 1);
        reader.set_position(sl, ss);
        return new_segment;
    }
    reader.set_position(sl, ss);
    *segment
}
