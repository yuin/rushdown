//! AST (Abstract Syntax Tree) module for the document representation.
//!
//! This module defines the core structures and functionalities for representing
//! and manipulating the AST of a document. It includes definitions for nodes,
//! node types, attributes, and various node operations.
//!
//! # Related macros
//!
//! rushdown provides several helper macros for working with AST nodes:
//!
//! - [`crate::matches_kind!`] - Helper macro to match kind data.
//! - [`crate::as_type_data!`] - Helper macro to downcast type data.
//! - [`crate::as_type_data_mut!`] - Helper macro to downcast mutable type data.
//! - [`crate::as_kind_data!`] - Helper macro to downcast kind data.
//! - [`crate::as_kind_data_mut!`] - Helper macro to downcast mutable kind data.
//! - [`crate::matches_extension_kind!`] - Helper macro to match extension kind.
//! - [`crate::as_extension_data!`] - Helper macro to downcast extension data.
//! - [`crate::as_extension_data_mut!`] - Helper macro to downcast mutable extension data.
//!
//! # Basic usage
//! ```rust
//!
//! use rushdown::ast::*;
//! use rushdown::{as_type_data_mut, as_type_data, as_kind_data};
//! use rushdown::text::Segment;
//!
//! let mut arena = Arena::new();
//! let source = "Hello, World!";
//! let doc_ref = arena.new_node(Document::new());
//! let paragraph_ref = arena.new_node(Paragraph::new());
//! let seg = Segment::new(0, source.len());
//! as_type_data_mut!(&mut arena[paragraph_ref], Block).append_source_line(seg);
//! let text_ref = arena.new_node(Text::new(seg));
//! paragraph_ref.append_child(&mut arena, text_ref);
//! doc_ref.append_child(&mut arena, paragraph_ref);
//!
//! assert_eq!(arena[paragraph_ref].first_child().unwrap(), text_ref);
//! assert_eq!(
//!     as_kind_data!(&arena[text_ref], Text).value().str(source),
//!     "Hello, World!"
//! );
//! assert_eq!(
//!     as_type_data!(&arena[paragraph_ref], Block)
//!         .source()
//!         .first()
//!         .unwrap()
//!         .str(source),
//!     "Hello, World!"
//! );
//! ```
//!
//! Nodes are stored in an arena for efficient memory management and access.
//! Each node is identified by a [`NodeRef`], which contains the index and unique ID of the node.
//!
//! You can get and manipulate nodes using the [`Arena`] and its methods.
//!
//! ```should_panic
//! use rushdown::ast::*;
//!
//! let mut arena = Arena::new();
//! let source = "Hello, World!";
//! let doc_ref = arena.new_node(Document::new());
//! let paragraph_ref = arena.new_node(Paragraph::new());
//! paragraph_ref.delete(&mut arena);
//!
//! let p = &arena[paragraph_ref]; // panics
//! ```
//!
//! ```rust
//! use rushdown::ast::*;
//!
//! let mut arena = Arena::new();
//! let source = "Hello, World!";
//! let doc_ref = arena.new_node(Document::new());
//! let paragraph_ref = arena.new_node(Paragraph::default());
//!
//! assert!(arena.get(paragraph_ref).is_some());
//!
//! paragraph_ref.delete(&mut arena);
//!
//! assert!(arena.get(paragraph_ref).is_none());
//! ```
//!
//! Each node belongs to a specific type and kind.
//!
//! ```text
//! - Node
//!    - type_data: node type(block or inline) specific data
//!    - kind_data: node kind(e.g. Text, Paragraph) specific data
//!    - parent, first_child, next_sibling... : relationships
//! ```
//!
//!

extern crate alloc;

use alloc::{borrow::Cow, boxed::Box, format, string::String, vec, vec::Vec};
// NodeRef {{{
use core::num::{NonZeroU32, NonZeroUsize};
use core::{
    any::Any,
    error::Error as CoreError,
    fmt::{self, Debug, Display, Formatter, Write},
    iter::IntoIterator,
    ops::{Index, IndexMut},
    result::Result as CoreResult,
};

use bitflags::bitflags;

use crate::{
    error::*,
    text,
    util::{StringMap, TinyVec},
};

/// Represents a referene to a node in the document.
#[derive(Debug, Clone, Copy)]
pub struct NodeRef {
    /// Index of the node in the arena, stored as `index + 1` so that
    /// `Option<NodeRef>` can use the null niche and stay 8 bytes.
    cell: NonZeroU32,
    id: u32,
}

impl Default for NodeRef {
    #[inline(always)]
    fn default() -> Self {
        NodeRef::new(0, 0)
    }
}

impl NodeRef {
    /// Creates a new NodeRef with the given index and id.
    pub const fn new(cell: usize, id: usize) -> Self {
        assert!(cell < u32::MAX as usize);
        assert!(id <= u32::MAX as usize);
        let cell = match NonZeroU32::new((cell as u32) + 1) {
            Some(cell) => cell,
            None => panic!("invalid cell"),
        };
        Self {
            cell,
            id: id as u32,
        }
    }

    #[inline(always)]
    const fn cell_index(self) -> usize {
        (self.cell.get() - 1) as usize
    }
}

impl PartialEq for NodeRef {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for NodeRef {}

/// An undefined NodeRef constant.
pub const NODE_REF_UNDEFINED: NodeRef = NodeRef {
    cell: match NonZeroU32::new(u32::MAX) {
        Some(cell) => cell,
        None => panic!("unreachable"),
    },
    id: u32::MAX,
};

impl Display for NodeRef {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "NodeRef(cell:{}, id:{})", self.cell_index(), self.id)
    }
}

impl NodeRef {
    /// Appends a child node to this node.
    /// This is a fast version that does not check for existing parent.
    pub(crate) fn append_child_fast(self, arena: &mut Arena, child_ref: NodeRef) {
        let lastref_opt;
        {
            let s = &mut arena[self];
            lastref_opt = s.last_child;
            s.last_child = Some(child_ref);
            if lastref_opt.is_none() {
                s.first_child = Some(child_ref);
            }
        }
        {
            let child = &mut arena[child_ref];
            child.parent = Some(self);
            child.previous_sibling = lastref_opt;
        }
        if let Some(lastref) = lastref_opt {
            arena[lastref].next_sibling = Some(child_ref);
        }
    }

    /// Appends a child node to this node.
    ///
    /// # Panics
    /// Panics if the operation fails(e.g. due to invalid NodeRef).
    #[inline(always)]
    pub fn append_child(self, arena: &mut Arena, child_ref: NodeRef) {
        self.try_append_child(arena, child_ref).unwrap();
    }

    /// Appends a child node to this node.
    pub fn try_append_child(self, arena: &mut Arena, child_ref: NodeRef) -> Result<()> {
        if arena[child_ref].parent().is_some() {
            child_ref.try_remove(arena)?;
        }
        let lastref_opt;
        {
            let parent = arena.try_get_mut(self)?;
            lastref_opt = parent.last_child;
            parent.last_child = Some(child_ref);
            if lastref_opt.is_none() {
                parent.first_child = Some(child_ref);
            }
        }
        {
            let child = arena.try_get_mut(child_ref)?;
            child.parent = Some(self);
            child.previous_sibling = lastref_opt;
        }
        if let Some(lastref) = lastref_opt {
            arena.try_get_mut(lastref)?.next_sibling = Some(child_ref);
        }
        Ok(())
    }

    /// Replace a child node with another node.
    /// Replaced child will be hard removed.
    ///
    /// # Panics
    /// Panics if the operation fails(e.g. due to invalid NodeRef).
    #[inline(always)]
    pub fn replace_child(self, arena: &mut Arena, target_ref: NodeRef, replacer_ref: NodeRef) {
        self.try_replace_child(arena, target_ref, replacer_ref)
            .unwrap();
    }

    /// Replace a child node with another node.
    /// Replaced child will be hard removed.
    pub fn try_replace_child(
        self,
        arena: &mut Arena,
        target_ref: NodeRef,
        replacer_ref: NodeRef,
    ) -> Result<()> {
        if arena.try_get(target_ref)?.parent != Some(self) {
            return Err(Error::invalid_node_operation(format!(
                "Target node {:?} is not a child of node {:?}",
                target_ref, self
            )));
        }
        let previous_ref_opt = arena[target_ref].previous_sibling;
        let next_ref_opt = arena[target_ref].next_sibling;

        {
            let replacer = arena.try_get_mut(replacer_ref)?;
            replacer.parent = Some(self);
            replacer.previous_sibling = previous_ref_opt;
            replacer.next_sibling = next_ref_opt;
        }

        if let Some(prev_ref) = previous_ref_opt {
            arena.try_get_mut(prev_ref)?.next_sibling = Some(replacer_ref);
        } else {
            arena.try_get_mut(self)?.first_child = Some(replacer_ref);
        }

        if let Some(next_ref) = next_ref_opt {
            arena.try_get_mut(next_ref)?.previous_sibling = Some(replacer_ref);
        } else {
            arena.try_get_mut(self)?.last_child = Some(replacer_ref);
        }

        // Clear the target node in the arena
        arena.arena[target_ref.cell_index()] = None;
        arena.free_indicies.push(target_ref.cell_index());
        Ok(())
    }

    /// Inserts a child node before a target node.
    ///
    /// # Panics
    /// Panics if the operation fails(e.g. due to invalid NodeRef).
    #[inline(always)]
    pub fn insert_before(self, arena: &mut Arena, target_ref: NodeRef, insertee_ref: NodeRef) {
        self.try_insert_before(arena, target_ref, insertee_ref)
            .unwrap();
    }

    /// Inserts a child node before a target node.
    pub fn try_insert_before(
        self,
        arena: &mut Arena,
        target_ref: NodeRef,
        insertee_ref: NodeRef,
    ) -> Result<()> {
        if arena[insertee_ref].parent().is_some() {
            insertee_ref.try_remove(arena)?;
        }
        if arena.try_get(target_ref)?.parent != Some(self) {
            return Err(Error::invalid_node_operation(format!(
                "Target node {:?} is not a child of node {:?}",
                target_ref, self
            )));
        }
        let prev = arena[target_ref].previous_sibling;
        {
            let insertee = arena.try_get_mut(insertee_ref)?;
            insertee.parent = Some(self);
            insertee.next_sibling = Some(target_ref);
            insertee.previous_sibling = prev;
        }

        if let Some(prev_ref) = arena[target_ref].previous_sibling {
            arena.try_get_mut(prev_ref)?.next_sibling = Some(insertee_ref);
        } else {
            arena.try_get_mut(self)?.first_child = Some(insertee_ref);
        }

        arena[target_ref].previous_sibling = Some(insertee_ref);
        if let Some(fc_ref) = arena.try_get(self)?.first_child {
            if fc_ref == target_ref {
                arena.try_get_mut(self)?.first_child = Some(insertee_ref);
            }
        }
        Ok(())
    }

    /// Inserts a child node after a target node.
    ///
    /// # Panics
    /// Panics if the operation fails(e.g. due to invalid NodeRef).
    #[inline(always)]
    pub fn insert_after(self, arena: &mut Arena, target_ref: NodeRef, insertee_ref: NodeRef) {
        self.try_insert_after(arena, target_ref, insertee_ref)
            .unwrap();
    }

    /// Inserts a child node after a target node.
    pub fn try_insert_after(
        self,
        arena: &mut Arena,
        target_ref: NodeRef,
        insertee_ref: NodeRef,
    ) -> Result<()> {
        if arena[insertee_ref].parent().is_some() {
            insertee_ref.try_remove(arena)?;
        }
        if arena.try_get(target_ref)?.parent != Some(self) {
            return Err(Error::invalid_node_operation(format!(
                "Target node {:?} is not a child of node {:?}",
                target_ref, self
            )));
        }
        let next = arena[target_ref].next_sibling;
        {
            let insertee = arena.try_get_mut(insertee_ref)?;
            insertee.parent = Some(self);
            insertee.previous_sibling = Some(target_ref);
            insertee.next_sibling = next;
        }

        if let Some(next_ref) = arena[target_ref].next_sibling {
            arena.try_get_mut(next_ref)?.previous_sibling = Some(insertee_ref);
        } else {
            arena.try_get_mut(self)?.last_child = Some(insertee_ref);
        }

        arena[target_ref].next_sibling = Some(insertee_ref);
        if let Some(lc_ref) = arena.try_get(self)?.last_child {
            if lc_ref == target_ref {
                arena.try_get_mut(self)?.last_child = Some(insertee_ref);
            }
        }
        Ok(())
    }

    /// Removes this node from the document.
    /// This does not remove its children.
    /// This does not remove the node from Arena.
    ///
    /// # Panics
    /// Panics if the operation fails(e.g. due to invalid NodeRef).
    #[inline(always)]
    pub fn remove(self, arena: &mut Arena) {
        self.try_remove(arena).unwrap();
    }

    /// Removes this node from the document.
    /// This does not remove its children.
    /// This does not remove the node from Arena.
    pub fn try_remove(self, arena: &mut Arena) -> Result<()> {
        let parent_ref_opt;
        let previous_ref_opt;
        let next_ref_opt;
        {
            let node = arena.try_get(self)?;
            parent_ref_opt = node.parent;
            previous_ref_opt = node.previous_sibling;
            next_ref_opt = node.next_sibling;
        }
        if let Some(parent_ref) = parent_ref_opt {
            let mparent = arena.try_get_mut(parent_ref)?;
            if mparent.first_child == Some(self) {
                mparent.first_child = next_ref_opt;
            }
            if mparent.last_child == Some(self) {
                mparent.last_child = previous_ref_opt;
            }
        }
        if let Some(previous_ref) = previous_ref_opt {
            let mprevious = arena.try_get_mut(previous_ref)?;
            mprevious.next_sibling = next_ref_opt;
        }
        if let Some(next_ref) = next_ref_opt {
            let mnext = arena.try_get_mut(next_ref)?;
            mnext.previous_sibling = previous_ref_opt;
        }
        let node = arena.try_get_mut(self)?;
        node.parent = None;
        node.previous_sibling = None;
        node.next_sibling = None;
        Ok(())
    }

    /// Deletes this node from the document, including all its children.
    /// This removes the node from Arena.
    ///
    /// # Panics
    ///
    /// Panics if the operation fails(e.g. due to invalid NodeRef).
    #[inline(always)]
    pub fn delete(self, arena: &mut Arena) {
        self.try_delete(arena).unwrap();
    }

    /// Removes this node from the document, including all its children.
    /// This removes the node from Arena.
    pub fn try_delete(self, arena: &mut Arena) -> Result<()> {
        let parent_ref_opt;
        let previous_ref_opt;
        let next_ref_opt;
        let first_ref_opt;
        {
            let node = arena.try_get(self)?;
            parent_ref_opt = node.parent;
            previous_ref_opt = node.previous_sibling;
            next_ref_opt = node.next_sibling;
            first_ref_opt = node.first_child;
        }
        if let Some(parent_ref) = parent_ref_opt {
            let mparent = arena.try_get_mut(parent_ref)?;
            if mparent.first_child == Some(self) {
                mparent.first_child = next_ref_opt;
            }
            if mparent.last_child == Some(self) {
                mparent.last_child = previous_ref_opt;
            }
        }
        if let Some(previous_ref) = previous_ref_opt {
            let mprevious = arena.try_get_mut(previous_ref)?;
            mprevious.next_sibling = next_ref_opt;
        }
        if let Some(next_ref) = next_ref_opt {
            let mnext = arena.try_get_mut(next_ref)?;
            mnext.previous_sibling = previous_ref_opt;
        }
        if first_ref_opt.is_some() {
            let mut currentref_opt = first_ref_opt;
            while let Some(current_ref) = currentref_opt {
                let current = arena.try_get_mut(current_ref)?;
                let nextref_opt = current.next_sibling;
                current_ref.try_delete(arena)?;
                currentref_opt = nextref_opt;
            }
        }
        // Clear the node in the arena
        arena.arena[self.cell_index()] = None;
        arena.free_indicies.push(self.cell_index());
        Ok(())
    }

    // Merges a given index into the last child of this node if
    // it can be merged, otherwise creates a new Text node and appends it to after current
    // last child.
    //
    // # Panics
    // Panics if the operation fails(e.g. due to invalid NodeRef).
    #[inline(always)]
    pub(crate) fn merge_or_append_text(
        self,
        arena: &mut Arena,
        index: text::Index,
        decoder: text::Decoder,
    ) {
        self.try_merge_or_append_text(arena, index, decoder)
            .unwrap();
    }

    // Merges a given index into the last child of this node if
    // it can be merged, otherwise creates a new Text node and appends it to after current
    // last child.
    pub(crate) fn try_merge_or_append_text(
        self,
        arena: &mut Arena,
        index: text::Index,
        decoder: text::Decoder,
    ) -> Result<()> {
        if let Some(last_child_ref) = arena.try_get(self)?.last_child {
            if let KindData::Text(text_node) = arena.try_get_mut(last_child_ref)?.kind_data_mut() {
                if let Some(s) = text_node.index() {
                    if s.stop() == index.start()
                        && text_node.value.decoder() == decoder
                        && !text_node.has_qualifiers(TextQualifier::SOFT_LINE_BREAK)
                        && !text_node.has_qualifiers(TextQualifier::TEMP)
                    {
                        text_node.value =
                            text::Value::Index(text::Index::new(s.start(), index.stop()), decoder);
                        return Ok(());
                    }
                }
            }
        }
        let new_node_ref = arena.new_node(Text::new(text::Value::Index(index, decoder)));
        self.try_append_child(arena, new_node_ref)?;
        Ok(())
    }

    /// Merges a given index into the text node after the target node if
    /// it can be merged, otherwise creates a new Text node and inserts it after the target node.
    ///
    // # Panics
    /// Panics if the operation fails(e.g. due to invalid NodeRef).
    #[inline(always)]
    pub(crate) fn merge_or_insert_after_text(
        self,
        arena: &mut Arena,
        target_ref: NodeRef,
        index: text::Index,
        decoder: text::Decoder,
    ) {
        self.try_merge_or_insert_after_text(arena, target_ref, index, decoder)
            .unwrap();
    }

    /// Merges a given index into the text node after the target node if
    /// it can be merged, otherwise creates a new Text node and inserts it after the target node.
    pub(crate) fn try_merge_or_insert_after_text(
        self,
        arena: &mut Arena,
        target_ref: NodeRef,
        index: text::Index,
        decoder: text::Decoder,
    ) -> Result<()> {
        if let KindData::Text(text_node) = arena.try_get_mut(target_ref)?.kind_data_mut() {
            if let Some(s) = text_node.index() {
                if s.stop() == index.start()
                    && text_node.value.decoder() == decoder
                    && !text_node.has_qualifiers(TextQualifier::SOFT_LINE_BREAK)
                    && !text_node.has_qualifiers(TextQualifier::TEMP)
                {
                    text_node.value =
                        text::Value::Index(text::Index::new(s.start(), index.stop()), decoder);
                    return Ok(());
                }
            }
        }
        let new_node_ref = arena.new_node(Text::new(text::Value::Index(index, decoder)));
        self.try_insert_after(arena, target_ref, new_node_ref)?;
        Ok(())
    }

    /// Merges a given index into the text node before the target node if
    /// it can be merged, otherwise creates a new Text node and inserts it before the target node.
    ///
    /// # Panics
    /// Panics if the operation fails(e.g. due to invalid NodeRef).
    #[inline(always)]
    pub(crate) fn merge_or_insert_before_text(
        self,
        arena: &mut Arena,
        target_ref: NodeRef,
        index: text::Index,
        decoder: text::Decoder,
    ) {
        self.try_merge_or_insert_before_text(arena, target_ref, index, decoder)
            .unwrap();
    }

    /// Merges a given index into the text node before the target node if
    /// it can be merged, otherwise creates a new Text node and inserts it before the target node.
    pub(crate) fn try_merge_or_insert_before_text(
        self,
        arena: &mut Arena,
        target_ref: NodeRef,
        index: text::Index,
        decoder: text::Decoder,
    ) -> Result<()> {
        if let KindData::Text(text_node) = arena.try_get_mut(target_ref)?.kind_data_mut() {
            if let Some(s) = text_node.index() {
                if s.start() == index.stop()
                    && text_node.value.decoder() == decoder
                    && !text_node.has_qualifiers(TextQualifier::TEMP)
                {
                    text_node.value =
                        text::Value::Index(text::Index::new(index.start(), s.stop()), decoder);
                    return Ok(());
                }
            }
        }
        let new_node_ref = arena.new_node(Text::new(text::Value::Index(index, decoder)));
        self.try_insert_before(arena, target_ref, new_node_ref)?;
        Ok(())
    }
}

// }}}

// Arena {{{

/// Options for creating a new arena.
#[derive(Default, Debug, Clone, Copy)]
pub struct ArenaOptions {
    /// Size of the initial arena for nodes.
    /// This defaults to 0.
    /// If this is set to 0, arena will be created with hints.
    pub initial_size: usize,

    /// Hint for the length of the source text.
    /// This will be used if `initial_size` is set to 0.
    pub source_len_hint: usize,
}

/// Represents an arena for storing nodes in the single document.
#[derive(Debug)]
pub struct Arena {
    /// The arena of nodes.
    arena: Vec<Option<Node>>,

    /// Unused (freed) indices in the arena.
    free_indicies: Vec<usize>,

    id_seq: usize,
}

impl Default for Arena {
    fn default() -> Self {
        Self::with_options(ArenaOptions::default())
    }
}

impl Arena {
    /// Creates a new arena with default options.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a new arena with the specified options.
    pub fn with_options(options: ArenaOptions) -> Self {
        let initial_size = if options.initial_size == 0 {
            if options.source_len_hint == 0 {
                1024
            } else {
                options.source_len_hint / 32
            }
        } else {
            options.initial_size
        };
        Self {
            arena: Vec::with_capacity(initial_size),
            free_indicies: Vec::with_capacity(initial_size / 16),
            id_seq: 0,
        }
    }

    /// Returns a Node for the given NodeRef.
    #[inline(always)]
    pub fn get(&self, id: NodeRef) -> Option<&Node> {
        match self.arena.get(id.cell_index()) {
            Some(Some(node)) => Some(node),
            _ => None,
        }
    }

    #[inline(always)]
    fn try_get(&self, id: NodeRef) -> Result<&Node> {
        match self.arena.get(id.cell_index()) {
            Some(Some(node)) => Ok(node),
            _ => Err(Error::invalid_node_ref(id)),
        }
    }

    /// Returns a mutable node to a Node for the given NodeRef.
    #[inline(always)]
    pub fn get_mut(&mut self, id: NodeRef) -> Option<&mut Node> {
        match self.arena.get_mut(id.cell_index()) {
            Some(Some(node)) => Some(node),
            _ => None,
        }
    }

    #[inline(always)]
    fn try_get_mut(&mut self, id: NodeRef) -> Result<&mut Node> {
        match self.arena.get_mut(id.cell_index()) {
            Some(Some(node)) => Ok(node),
            _ => Err(Error::invalid_node_ref(id)),
        }
    }

    /// Creates a new node ref with the given data.
    /// `kind` must consistent with the type of `data`.
    pub fn new_node<T: Into<KindData> + 'static>(&mut self, data: T) -> NodeRef {
        let node = Node::new(data);

        let cell = if let Some(index) = self.free_indicies.pop() {
            self.arena[index] = Some(node);
            index
        } else {
            let index = self.arena.len();
            self.arena.push(Some(node));
            index
        };

        let node_ref = NodeRef::new(cell, self.id_seq);
        self.id_seq += 1;
        node_ref
    }
}

/// Implements indexing for Arena to access nodes by NodeRef.
/// This panics if the NodeRef is invalid.
impl Index<NodeRef> for Arena {
    type Output = Node;
    #[inline(always)]
    fn index(&self, node_ref: NodeRef) -> &Self::Output {
        match &self.arena[node_ref.cell_index()] {
            Some(node) => node,
            None => panic!("Invalid node reference"),
        }
    }
}

/// Implements mutable indexing for Arena to access nodes by NodeRef.
/// This panics if the NodeRef is invalid.
impl IndexMut<NodeRef> for Arena {
    #[inline(always)]
    fn index_mut(&mut self, node_ref: NodeRef) -> &mut Self::Output {
        match &mut self.arena[node_ref.cell_index()] {
            Some(node) => node,
            None => panic!("Invalid node reference"),
        }
    }
}

// }}}

// Metadata & Attributes {{{

/// A value type for metadata.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Meta {
    #[default]
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    Sequence(Vec<Meta>),
    Mapping(StringMap<Meta>),
}

macro_rules! impl_meta_as {
    ($name: ident, $variant:ident, $ty:ty) => {
        /// Returns the value if this Meta is a $variant, otherwise returns None.
        pub fn $name(&self) -> Option<&$ty> {
            let Meta::$variant(v) = self else { return None };
            Some(v)
        }
    };
}

impl Meta {
    /// Takes the value of this Meta, leaving Null in its place.
    pub fn take(&mut self) -> Meta {
        core::mem::replace(self, Meta::Null)
    }

    /// Returns a mutable reference to the value if this Meta is a Mapping, otherwise returns None.
    pub fn as_mapping_mut(&mut self) -> Option<&mut StringMap<Meta>> {
        let Meta::Mapping(m) = self else { return None };
        Some(m)
    }

    /// Returns a mutable reference to the value if this Meta is a Sequence, otherwise returns
    /// None.
    pub fn as_sequence_mut(&mut self) -> Option<&mut Vec<Meta>> {
        let Meta::Sequence(s) = self else { return None };
        Some(s)
    }

    impl_meta_as!(as_bool, Bool, bool);
    impl_meta_as!(as_int, Int, i64);
    impl_meta_as!(as_float, Float, f64);
    impl_meta_as!(as_str, String, str);
    impl_meta_as!(as_sequence, Sequence, Vec<Meta>);
    impl_meta_as!(as_mapping, Mapping, StringMap<Meta>);
}

/// Metadata associated with a document.
pub type Metadata = StringMap<Meta>;

/// Attributes associated with a node.
pub type Attributes = StringMap<text::Value>;

// }}} Metadata & Attributes

// Node & Data {{{

/// Represents the data of a node in the document.
/// This is an enum that can hold different types of node data.
#[derive(Debug)]
#[non_exhaustive]
pub enum KindData {
    Document(Document),
    Paragraph(Paragraph),
    Heading(Heading),
    ThematicBreak(ThematicBreak),
    CodeBlock(CodeBlock),
    Blockquote(Blockquote),
    List(List),
    ListItem(ListItem),
    HtmlBlock(HtmlBlock),
    Text(Text),
    CodeSpan(CodeSpan),
    Emphasis(Emphasis),
    Strong(Strong),
    Link(Link),
    Image(Image),
    RawHtml(RawHtml),
    LinkReferenceDefinition(LinkReferenceDefinition),

    Table(Table),
    TableHeader(TableHeader),
    TableBody(TableBody),
    TableRow(TableRow),
    TableCell(TableCell),

    Strikethrough(Strikethrough),

    Extension(Box<dyn ExtensionData>),
}

impl KindData {
    /// Returns the type of the node.
    pub fn typ(&self) -> NodeType {
        match self {
            KindData::Document(n) => n.typ(),
            KindData::Paragraph(n) => n.typ(),
            KindData::Heading(n) => n.typ(),
            KindData::ThematicBreak(n) => n.typ(),
            KindData::CodeBlock(n) => n.typ(),
            KindData::Blockquote(n) => n.typ(),
            KindData::List(n) => n.typ(),
            KindData::ListItem(n) => n.typ(),
            KindData::HtmlBlock(n) => n.typ(),
            KindData::Text(n) => n.typ(),
            KindData::CodeSpan(n) => n.typ(),
            KindData::Emphasis(n) => n.typ(),
            KindData::Strong(n) => n.typ(),
            KindData::Link(n) => n.typ(),
            KindData::Image(n) => n.typ(),
            KindData::RawHtml(n) => n.typ(),
            KindData::LinkReferenceDefinition(n) => n.typ(),

            KindData::Table(n) => n.typ(),
            KindData::TableHeader(n) => n.typ(),
            KindData::TableBody(n) => n.typ(),
            KindData::TableRow(n) => n.typ(),
            KindData::TableCell(n) => n.typ(),

            KindData::Strikethrough(n) => n.typ(),

            KindData::Extension(n) => n.typ(),
        }
    }

    /// Returns the kind name of the node.
    pub fn kind_name(&self) -> &'static str {
        match self {
            KindData::Document(n) => n.kind_name(),
            KindData::Paragraph(n) => n.kind_name(),
            KindData::Heading(n) => n.kind_name(),
            KindData::ThematicBreak(n) => n.kind_name(),
            KindData::CodeBlock(n) => n.kind_name(),
            KindData::Blockquote(n) => n.kind_name(),
            KindData::List(n) => n.kind_name(),
            KindData::ListItem(n) => n.kind_name(),
            KindData::HtmlBlock(n) => n.kind_name(),
            KindData::Text(n) => n.kind_name(),
            KindData::CodeSpan(n) => n.kind_name(),
            KindData::Emphasis(n) => n.kind_name(),
            KindData::Strong(n) => n.kind_name(),
            KindData::Link(n) => n.kind_name(),
            KindData::Image(n) => n.kind_name(),
            KindData::RawHtml(n) => n.kind_name(),
            KindData::LinkReferenceDefinition(n) => n.kind_name(),

            KindData::Table(n) => n.kind_name(),
            KindData::TableHeader(n) => n.kind_name(),
            KindData::TableBody(n) => n.kind_name(),
            KindData::TableRow(n) => n.kind_name(),
            KindData::TableCell(n) => n.kind_name(),

            KindData::Strikethrough(n) => n.kind_name(),

            KindData::Extension(n) => n.kind_name(),
        }
    }

    /// Returns the first visible character of this node data.
    /// Returns [`None`] for block nodes.
    pub fn first_char(&self, node: &Node, arena: &Arena, source: &str) -> Option<char> {
        match self {
            KindData::Text(n) => n.first_char(node, arena, source),
            KindData::CodeSpan(n) => n.first_char(node, arena, source),
            KindData::Emphasis(n) => n.first_char(node, arena, source),
            KindData::Strong(n) => n.first_char(node, arena, source),
            KindData::Link(n) => n.first_char(node, arena, source),
            KindData::Image(n) => n.first_char(node, arena, source),
            KindData::RawHtml(n) => n.first_char(node, arena, source),
            KindData::Strikethrough(n) => n.first_char(node, arena, source),
            KindData::Extension(n) if n.typ() == NodeType::Inline => {
                n.first_char(node, arena, source)
            }
            _ => None,
        }
    }

    /// Returns the last visible character of this node data.
    /// Returns [`None`] for block nodes.
    pub fn last_char(&self, node: &Node, arena: &Arena, source: &str) -> Option<char> {
        match self {
            KindData::Text(n) => n.last_char(node, arena, source),
            KindData::CodeSpan(n) => n.last_char(node, arena, source),
            KindData::Emphasis(n) => n.last_char(node, arena, source),
            KindData::Strong(n) => n.last_char(node, arena, source),
            KindData::Link(n) => n.last_char(node, arena, source),
            KindData::Image(n) => n.last_char(node, arena, source),
            KindData::RawHtml(n) => n.last_char(node, arena, source),
            KindData::Strikethrough(n) => n.last_char(node, arena, source),
            KindData::Extension(n) if n.typ() == NodeType::Inline => {
                n.last_char(node, arena, source)
            }
            _ => None,
        }
    }

    /// Pretty prints the node data.
    pub fn pretty_print(&self, w: &mut dyn Write, source: &str, level: usize) -> fmt::Result {
        match self {
            KindData::Document(n) => n.pretty_print(w, source, level),
            KindData::Paragraph(n) => n.pretty_print(w, source, level),
            KindData::Heading(n) => n.pretty_print(w, source, level),
            KindData::ThematicBreak(n) => n.pretty_print(w, source, level),
            KindData::CodeBlock(n) => n.pretty_print(w, source, level),
            KindData::Blockquote(n) => n.pretty_print(w, source, level),
            KindData::List(n) => n.pretty_print(w, source, level),
            KindData::ListItem(n) => n.pretty_print(w, source, level),
            KindData::HtmlBlock(n) => n.pretty_print(w, source, level),
            KindData::Text(n) => n.pretty_print(w, source, level),
            KindData::CodeSpan(n) => n.pretty_print(w, source, level),
            KindData::Emphasis(n) => n.pretty_print(w, source, level),
            KindData::Strong(n) => n.pretty_print(w, source, level),
            KindData::Link(n) => n.pretty_print(w, source, level),
            KindData::Image(n) => n.pretty_print(w, source, level),
            KindData::RawHtml(n) => n.pretty_print(w, source, level),
            KindData::LinkReferenceDefinition(n) => n.pretty_print(w, source, level),

            KindData::Table(n) => n.pretty_print(w, source, level),
            KindData::TableHeader(n) => n.pretty_print(w, source, level),
            KindData::TableBody(n) => n.pretty_print(w, source, level),
            KindData::TableRow(n) => n.pretty_print(w, source, level),
            KindData::TableCell(n) => n.pretty_print(w, source, level),

            KindData::Strikethrough(n) => n.pretty_print(w, source, level),

            KindData::Extension(n) => n.pretty_print(w, source, level),
        }
    }
}

/// An enum representing the type of a node: Block or Inline.
#[derive(Debug, PartialEq, Eq, Copy, Clone)]
#[non_exhaustive]
pub enum NodeType {
    ContainerBlock,
    LeafBlock,
    Inline,
}

impl From<NodeType> for TypeData {
    fn from(t: NodeType) -> Self {
        match t {
            NodeType::ContainerBlock => TypeData::Block(Block {
                btype: BlockType::Container,
                ..Default::default()
            }),
            NodeType::LeafBlock => TypeData::Block(Block {
                btype: BlockType::Leaf,
                ..Default::default()
            }),
            NodeType::Inline => TypeData::Inline(Inline::default()),
        }
    }
}

/// A Data associated with its [`NodeType`].
#[derive(Debug)]
#[non_exhaustive]
pub enum TypeData {
    Block(Block),
    Inline(Inline),
}

/// Types of blocks.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum BlockType {
    Container,
    Leaf,
}

/// A Data associated with block type nodes.
#[derive(Debug)]
pub struct Block {
    btype: BlockType,

    source: Option<Vec<text::Segment>>,

    has_blank_previous_line: bool,
}

impl Default for Block {
    fn default() -> Self {
        Self {
            btype: BlockType::Container,
            source: None,
            has_blank_previous_line: false,
        }
    }
}

impl Block {
    /// Returns true if this block is a container block.
    #[inline(always)]
    pub fn is_container(&self) -> bool {
        self.btype == BlockType::Container
    }

    /// Returns true if this block is a leaf block.
    #[inline(always)]
    pub fn is_leaf(&self) -> bool {
        self.btype == BlockType::Leaf
    }

    /// Takes the source of this block, leaving None in its place.
    pub fn take_source(&mut self) -> Vec<text::Segment> {
        self.source.take().unwrap_or_default()
    }

    /// Puts back the source of this block.
    pub fn put_back_source(&mut self, source: Vec<text::Segment>) {
        self.source = Some(source);
    }

    /// Returns the source of this block.
    /// This value will be parsed into children inline nodes of this block.
    #[inline(always)]
    pub fn source(&self) -> &text::Block {
        self.source.as_deref().unwrap_or(&[])
    }

    /// Appends a source line to this block.
    #[inline(always)]
    pub fn append_source_line(&mut self, line: text::Segment) {
        if let Some(source) = &mut self.source {
            source.push(line);
        } else {
            self.source = Some(Vec::with_capacity(4));
            self.source.as_mut().unwrap().push(line);
        }
    }

    /// Appends source lines to this block.
    #[inline(always)]
    pub fn append_source_lines(&mut self, lines: &text::Block) {
        if let Some(source) = &mut self.source {
            source.extend_from_slice(lines);
        } else {
            self.source = Some(lines.to_vec());
        }
    }

    /// Replaces a source line at the given index with the given line.
    #[inline(always)]
    pub fn replace_source_line(&mut self, index: usize, line: text::Segment) {
        if let Some(source) = &mut self.source {
            if index < source.len() {
                source[index] = line;
            }
        }
    }

    /// Removes a source line at the given index.
    #[inline(always)]
    pub fn remove_source_line(&mut self, index: usize) {
        if let Some(source) = &mut self.source {
            if index < source.len() {
                source.remove(index);
            }
        }
    }

    /// Returns true if this block has a blank line before it.
    #[inline(always)]
    pub fn has_blank_previous_line(&self) -> bool {
        self.has_blank_previous_line
    }

    /// Sets whether this block has a blank line before it.
    #[inline(always)]
    pub fn set_blank_previous_line(&mut self, value: bool) {
        self.has_blank_previous_line = value;
    }
}

/// A Data associated with inline type nodes.
#[derive(Debug, Default)]
pub struct Inline {}

/// Represents a node in the document.
#[derive(Debug)]
pub struct Node {
    kind_data: KindData,
    type_data: TypeData,
    parent: Option<NodeRef>,
    first_child: Option<NodeRef>,
    next_sibling: Option<NodeRef>,
    previous_sibling: Option<NodeRef>,
    last_child: Option<NodeRef>,
    attributes: Attributes,
    /// Position in the source, stored as `pos + 1` so that the option fits in 8 bytes.
    pos: Option<NonZeroUsize>,
}

impl Node {
    pub fn new<T: Into<KindData> + 'static>(data: T) -> Self {
        let d: KindData = data.into();
        let t: NodeType = d.typ();
        Self {
            kind_data: d,
            type_data: t.into(),
            parent: None,
            first_child: None,
            next_sibling: None,
            previous_sibling: None,
            last_child: None,
            attributes: Attributes::new(),
            pos: None,
        }
    }

    /// Returns the data of the node.
    pub fn kind_data(&self) -> &KindData {
        &self.kind_data
    }

    /// Returns mutable data of the node.
    pub fn kind_data_mut(&mut self) -> &mut KindData {
        &mut self.kind_data
    }

    /// Returns the data of the node for its type.
    pub fn type_data(&self) -> &TypeData {
        &self.type_data
    }

    /// Returns mutable data of the node for its type.
    pub fn type_data_mut(&mut self) -> &mut TypeData {
        &mut self.type_data
    }

    /// Returns the parent of the node.
    #[inline(always)]
    pub fn parent(&self) -> Option<NodeRef> {
        self.parent
    }

    /// Sets the parent of the node.
    #[inline(always)]
    pub fn set_parent(&mut self, parent: NodeRef) {
        self.parent = Some(parent);
    }

    /// Returns the first child of the node.
    #[inline(always)]
    pub fn first_child(&self) -> Option<NodeRef> {
        self.first_child
    }

    /// Returns true if has any child.
    #[inline(always)]
    pub fn has_children(&self) -> bool {
        self.first_child.is_some()
    }

    /// Sets the first child of the node.
    #[inline(always)]
    pub fn set_first_child(&mut self, child: NodeRef) {
        self.first_child = Some(child);
    }

    /// Returns the next sibling of the node.
    #[inline(always)]
    pub fn next_sibling(&self) -> Option<NodeRef> {
        self.next_sibling
    }

    /// Sets the next sibling of the node.
    #[inline(always)]
    pub fn set_next_sibling(&mut self, sibling: NodeRef) {
        self.next_sibling = Some(sibling);
    }

    /// Returns the previous sibling of the node.
    #[inline(always)]
    pub fn previous_sibling(&self) -> Option<NodeRef> {
        self.previous_sibling
    }

    /// Sets the previous sibling of the node.
    #[inline(always)]
    pub fn set_previous_sibling(&mut self, sibling: NodeRef) {
        self.previous_sibling = Some(sibling);
    }

    /// Returns the last child of the node.
    #[inline(always)]
    pub fn last_child(&self) -> Option<NodeRef> {
        self.last_child
    }

    /// Sets the last child of the node.
    #[inline(always)]
    pub fn set_last_child(&mut self, child: NodeRef) {
        self.last_child = Some(child);
    }

    /// Returns the last child of the node.
    /// Since this method keeps arena reference,
    /// you can not mutate the node data through this method.
    /// Mutating the node data requires a mutable reference to the arena.
    #[inline(always)]
    pub fn children<'a>(&self, arena: &'a Arena) -> Siblings<'a> {
        Siblings {
            arena,
            front: self.first_child,
            back: self.last_child,
        }
    }

    /// Returns the children of the node as a vector.
    /// Since this method does keep arena reference,
    /// you can mutate the node data through this method.
    #[inline(always)]
    pub fn children_mut(&self, arena: &Arena) -> NodesMut {
        NodesMut::with_vec(self.children(arena).collect())
    }

    /// Returns the first visible character of this node, if any.
    /// Returns [`None`] for block nodes.
    /// See [`InlineChars`] for how each inline node kind determines its character.
    pub fn first_char(&self, arena: &Arena, source: &str) -> Option<char> {
        self.kind_data.first_char(self, arena, source)
    }

    /// Returns the last visible character of this node, if any.
    /// Returns [`None`] for block nodes.
    /// See [`InlineChars`] for how each inline node kind determines its character.
    pub fn last_char(&self, arena: &Arena, source: &str) -> Option<char> {
        self.kind_data.last_char(self, arena, source)
    }

    /// Returns the first character found in the children of this node.
    /// At most 64 children are visited.
    pub fn first_char_of_children(&self, arena: &Arena, source: &str) -> Option<char> {
        self.children(arena)
            .take(MAX_CHILD_CHAR_SCAN)
            .find_map(|c| arena[c].first_char(arena, source))
    }

    /// Returns the last character found in the children of this node.
    /// At most 64 children are visited.
    pub fn last_char_of_children(&self, arena: &Arena, source: &str) -> Option<char> {
        self.children(arena)
            .rev()
            .take(MAX_CHILD_CHAR_SCAN)
            .find_map(|c| arena[c].last_char(arena, source))
    }

    /// Returns the attributes of the node.
    #[inline(always)]
    pub fn attributes(&self) -> &Attributes {
        &self.attributes
    }

    /// Returns mutable attributes of the node.
    #[inline(always)]
    pub fn attributes_mut(&mut self) -> &mut Attributes {
        &mut self.attributes
    }

    /// Sets the position of the node in the source text.
    #[inline(always)]
    pub fn set_pos(&mut self, pos: usize) {
        self.pos = NonZeroUsize::new(pos + 1);
    }

    #[inline(always)]
    pub(crate) fn has_pos(&self) -> bool {
        self.pos.is_some()
    }

    /// Returns the position of the node in the source text if available, otherwise returns None.
    #[inline(always)]
    pub fn pos(&self) -> Option<usize> {
        match &self.kind_data() {
            KindData::Text(n) => n.index().map(|i| i.start()),
            _ => self.pos.map(|p| p.get() - 1),
        }
    }

    /// Returns the owner document of the node if available, otherwise returns None.
    pub fn owner_document(&self, arena: &Arena) -> Option<NodeRef> {
        let mut current = self.parent?;
        while let Some(parent) = arena.get(current)?.parent {
            current = parent;
        }
        if matches!(arena[current].kind_data(), KindData::Document(_)) {
            Some(current)
        } else {
            None
        }
    }
}

/// An iterator over the siblings of a node in the arena.
pub struct Siblings<'a> {
    arena: &'a Arena,
    front: Option<NodeRef>,
    back: Option<NodeRef>,
}

impl Iterator for Siblings<'_> {
    type Item = NodeRef;
    fn next(&mut self) -> Option<Self::Item> {
        if let Some(current) = self.front {
            let node = self.arena.get(current)?;
            self.front = node.next_sibling;
            if self.back.is_none() {
                self.back = Some(current);
            }
            Some(current)
        } else {
            None
        }
    }
}

impl DoubleEndedIterator for Siblings<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        if let Some(current) = self.back {
            let node = self.arena.get(current)?;
            self.back = node.previous_sibling;
            if self.front.is_none() {
                self.front = Some(current);
            }
            Some(current)
        } else {
            None
        }
    }
}

/// A mutable iterator over nodes in the arena.
pub struct NodesMut {
    iter: vec::IntoIter<NodeRef>,
}

impl NodesMut {
    /// Creates a new NodesMut from a vector of NodeRefs.
    fn with_vec(vec: Vec<NodeRef>) -> Self {
        NodesMut {
            iter: vec.into_iter(),
        }
    }
}

impl Iterator for NodesMut {
    type Item = NodeRef;
    fn next(&mut self) -> Option<Self::Item> {
        self.iter.next()
    }
}

impl DoubleEndedIterator for NodesMut {
    fn next_back(&mut self) -> Option<Self::Item> {
        self.iter.next_back()
    }
}

/// The maximum number of children visited while looking for the first or last
/// visible character of a node.
const MAX_CHILD_CHAR_SCAN: usize = 64;

/// Provides the visible characters at the boundaries of an inline node.
/// These characters are used by line break strategies to decide whether a soft line
/// break should be rendered.
///
/// Implementors receive the [`Node`] that holds this data so the default implementations
/// can descend into its children. Text and code spans use their decoded values, and raw
/// HTML is treated as `<` and `>`. Auto links use their link text. All other inline nodes use the first or last character
/// found in their descendants.
///
/// This trait is a supertrait of [`ExtensionData`] because extensions can add inline
/// nodes. Block extensions can use the default implementations.
pub trait InlineChars {
    /// Returns the first visible character of `node`, which has this data.
    /// The default implementation uses the first descendant that has a character.
    fn first_char(&self, node: &Node, arena: &Arena, source: &str) -> Option<char> {
        node.first_char_of_children(arena, source)
    }

    /// Returns the last visible character of `node`, which has this data.
    /// The default implementation uses the last descendant that has a character.
    fn last_char(&self, node: &Node, arena: &Arena, source: &str) -> Option<char> {
        node.last_char_of_children(arena, source)
    }
}

/// A trait for pretty printing node data.
pub trait PrettyPrint {
    /// Pretty prints the node data.
    fn pretty_print(&self, w: &mut dyn Write, source: &str, level: usize) -> fmt::Result;
}

/// Trait for node kinds.
pub trait NodeKind {
    /// Returns the type of this kind belongs to.
    fn typ(&self) -> NodeType;

    /// Returns the kind name.
    fn kind_name(&self) -> &'static str;
}

fn pp(
    w: &mut dyn Write,
    arena: &Arena,
    node_ref: NodeRef,
    source: &str,
    level: usize,
) -> fmt::Result {
    let indent = pp_indent(level);
    {
        let node = arena.get(node_ref).ok_or(fmt::Error)?;

        writeln!(w, "{}{} {{", indent, node.kind_data.kind_name())?;
        node.kind_data.pretty_print(w, source, level + 1)?;
    }
    let indent2 = pp_indent(level + 1);
    let indent3 = pp_indent(level + 2);
    writeln!(w, "{}Ref: {}", indent2, node_ref)?;
    writeln!(
        w,
        "{}Pos: {}",
        indent2,
        arena[node_ref]
            .pos()
            .map_or(String::from("None"), |p| format!("{}", p))
    )?;
    if let TypeData::Block(block) = arena[node_ref].type_data() {
        if block.source().is_empty() {
            writeln!(w, "{}Source: []", indent2)?;
        } else {
            writeln!(w, "{}Source: [", indent2)?;
            let mut nr = false;
            for line in block.source() {
                let l = line.str(source);
                write!(w, "{}{}", indent3, l)?;
                nr = l.ends_with('\n') || l.ends_with('\r');
            }
            if !nr {
                writeln!(w)?;
            }
            writeln!(w, "{}]", indent2)?;
        }
        if block.has_blank_previous_line() {
            writeln!(w, "{}HasBlankPreviousLine: true", indent2)?;
        } else {
            writeln!(w, "{}HasBlankPreviousLine: false", indent2)?;
        }
    }

    if !arena[node_ref].attributes().is_empty() {
        write!(w, "{}Attributes ", indent2)?;
        writeln!(w, "{{")?;
        for (key, value) in arena[node_ref].attributes() {
            write!(w, "{}{}: ", indent3, key)?;
            writeln!(w, "{}", value.str(source))?;
        }
        write!(w, "{}", indent2)?;
        writeln!(w, "}}")?;
    }

    for child in arena[node_ref].children(arena) {
        pp(w, arena, child, source, level + 1)?;
    }

    write!(w, "{}", indent)?;
    writeln!(w, "}}")
}

/// Pretty prints the AST.
pub fn pretty_print(
    w: &mut dyn Write,
    arena: &Arena,
    node_ref: NodeRef,
    source: &str,
) -> fmt::Result {
    pp(w, arena, node_ref, source, 0)
}

/// Returns a string with indentation for pretty printing.
pub fn pp_indent(level: usize) -> String {
    "  ".repeat(level)
}

// }}}

// Walk {{{

/// Status for walking the AST.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum WalkStatus {
    /// Indicates no more walking needed.
    Stop,

    /// Indicates that Walk wont walk on children of current node.
    SkipChildren,

    /// Indicates that Walk should continue walking.
    Continue,

    /// Indicates that Walk is done.
    Ok,
}

/// Trait for walking the AST.
/// You can not mutate the AST while walking it.
/// If you want to mutate the AST, collect the node refs and mutate them after walking.
pub trait Walk<E> {
    fn walk(
        &mut self,
        arena: &Arena,
        node_ref: NodeRef,
        entering: bool,
    ) -> CoreResult<WalkStatus, E>;
}

impl<F, E> Walk<E> for F
where
    F: FnMut(&Arena, NodeRef, bool) -> CoreResult<WalkStatus, E>,
{
    fn walk(
        &mut self,
        arena: &Arena,
        node_ref: NodeRef,
        entering: bool,
    ) -> CoreResult<WalkStatus, E> {
        self(arena, node_ref, entering)
    }
}

#[inline]
fn walk_children<E: CoreError + 'static>(
    arena: &Arena,
    node: &Node,
    walker: &mut impl Walk<E>,
) -> CoreResult<Option<WalkStatus>, CallbackError<E>> {
    let mut child_opt = node.first_child();
    while let Some(child_ref) = child_opt {
        let child_node = arena.try_get(child_ref).map_err(CallbackError::Internal)?;
        child_opt = child_node.next_sibling();
        let status = walker
            .walk(arena, child_ref, true)
            .map_err(CallbackError::Callback)?;
        if status == WalkStatus::Stop {
            return Ok(Some(WalkStatus::Stop));
        }
        if status != WalkStatus::SkipChildren && walk_children(arena, child_node, walker)?.is_some()
        {
            return Ok(Some(WalkStatus::Stop));
        }
        if walker
            .walk(arena, child_ref, false)
            .map_err(CallbackError::Callback)?
            == WalkStatus::Stop
        {
            return Ok(Some(WalkStatus::Stop));
        }
    }
    Ok(None)
}

/// Walks the AST starting from the given node reference.
/// You can not mutate the AST while walking it.
/// If you want to mutate the AST, collect the node refs and mutate them after walking.
///
/// # Examples
///
/// ```rust
/// use core::result::Result;
/// use core::error::Error;
/// use core::fmt::{self, Display, Formatter};
/// use rushdown::ast::*;
/// use rushdown::matches_kind;
///
/// #[derive(Debug)]
/// enum UserError { SomeError(&'static str) }
///
/// impl Error for UserError {}
///
/// impl Display for UserError {
///     fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
///         match self { UserError::SomeError(msg) => write!(f, "UserError: {}", msg) }
///     }
/// }
///
/// let mut arena = Arena::default();
/// let doc_ref = arena.new_node(Document::new());
/// let paragraph_ref1 = arena.new_node(Paragraph::default());
/// let text1 = arena.new_node(Text::new("Hello, World!"));
/// let paragraph_ref2 = arena.new_node(Paragraph::default());
/// let text2 = arena.new_node(Text::new("This is a test."));
///
/// doc_ref.append_child(&mut arena, paragraph_ref1);
/// paragraph_ref1.append_child(&mut arena, text1);
/// doc_ref.append_child(&mut arena, paragraph_ref2);
/// paragraph_ref2.append_child(&mut arena, text2);
///
/// let mut target: Option<NodeRef> = None;
///
/// walk(&arena, doc_ref, &mut |arena: &Arena,
///                             node_ref: NodeRef,
///                             entering: bool| -> Result<WalkStatus, UserError > {
///     if entering {
///         if let Some(fc) = arena[node_ref].first_child() {
///             if let KindData::Text(t) = &arena[fc].kind_data() {
///                 if t.value().str("").contains("test") {
///                     target = Some(node_ref);
///                 }
///                 if t.value().str("").contains("error") {
///                     return Err(UserError::SomeError("Some error occurred"));
///                 }
///             }
///         }
///     }
///     Ok(WalkStatus::Continue)
/// }).ok();
/// assert_eq!(target, Some(paragraph_ref2));
/// ```
///
pub fn walk<E: CoreError + 'static>(
    arena: &Arena,
    node_ref: NodeRef,
    walker: &mut impl Walk<E>,
) -> CoreResult<WalkStatus, CallbackError<E>> {
    let status = walker
        .walk(arena, node_ref, true)
        .map_err(CallbackError::Callback)?;
    if status == WalkStatus::Stop {
        return Ok(WalkStatus::Stop);
    }

    if status != WalkStatus::SkipChildren {
        let node = arena.try_get(node_ref).map_err(CallbackError::Internal)?;
        if walk_children(arena, node, walker)?.is_some() {
            return Ok(WalkStatus::Stop);
        }
    }

    if walker
        .walk(arena, node_ref, false)
        .map_err(CallbackError::Callback)?
        == WalkStatus::Stop
    {
        return Ok(WalkStatus::Stop);
    }

    Ok(WalkStatus::Ok)
}

// }}} Walk

// Blocks {{{

//   Document {{{

/// Represents the root document node.
#[derive(Debug)]
pub struct Document {
    meta: Metadata,
}

impl Default for Document {
    fn default() -> Self {
        Self {
            meta: Metadata::new(),
        }
    }
}

impl Document {
    /// Creates a new [`Document`] node.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the metadata of the document.
    #[inline(always)]
    pub fn metadata(&self) -> &Metadata {
        &self.meta
    }

    /// Returns mutable attributes of the document.
    #[inline(always)]
    pub fn metadata_mut(&mut self) -> &mut Metadata {
        &mut self.meta
    }
}

impl NodeKind for Document {
    fn typ(&self) -> NodeType {
        NodeType::ContainerBlock
    }

    fn kind_name(&self) -> &'static str {
        "Document"
    }
}

impl PrettyPrint for Document {
    fn pretty_print(&self, _w: &mut dyn Write, _source: &str, _level: usize) -> fmt::Result {
        Ok(())
    }
}

impl From<Document> for KindData {
    fn from(data: Document) -> Self {
        KindData::Document(data)
    }
}

//   }}}

//   Paragraph {{{

/// Represents a paragraph node.
#[derive(Debug, Default)]
pub struct Paragraph {}

impl Paragraph {
    /// Creates a new [`Paragraph`] node.
    pub fn new() -> Self {
        Self::default()
    }
}

impl NodeKind for Paragraph {
    fn typ(&self) -> NodeType {
        NodeType::LeafBlock
    }

    fn kind_name(&self) -> &'static str {
        "Paragraph"
    }
}

impl PrettyPrint for Paragraph {
    fn pretty_print(&self, _w: &mut dyn Write, _source: &str, _level: usize) -> fmt::Result {
        Ok(())
    }
}

impl From<Paragraph> for KindData {
    fn from(data: Paragraph) -> Self {
        KindData::Paragraph(data)
    }
}

//   }}} Paragraph

//   Heading {{{

/// Kinds of headings.
#[derive(Debug, PartialEq, Eq, Copy, Clone, Default)]
#[non_exhaustive]
pub enum HeadingKind {
    #[default]
    Atx,
    Setext,
}

/// Represents a heading node.
#[derive(Debug, Default)]
pub struct Heading {
    heading_kind: HeadingKind,
    level: u8,
}

impl Heading {
    /// Creates a new [`Heading`] with the given level.
    pub fn new(heading_kind: HeadingKind, level: u8) -> Self {
        Self {
            heading_kind,
            level,
        }
    }

    /// Returns the level of the heading.
    #[inline(always)]
    pub fn level(&self) -> u8 {
        self.level
    }

    /// Returns the kind of the heading.
    #[inline(always)]
    pub fn heading_kind(&self) -> HeadingKind {
        self.heading_kind
    }
}

impl NodeKind for Heading {
    fn typ(&self) -> NodeType {
        NodeType::LeafBlock
    }

    fn kind_name(&self) -> &'static str {
        "Heading"
    }
}

impl PrettyPrint for Heading {
    fn pretty_print(&self, w: &mut dyn Write, _source: &str, level: usize) -> fmt::Result {
        writeln!(w, "{}Level: {}", pp_indent(level), self.level())
    }
}

impl From<Heading> for KindData {
    fn from(data: Heading) -> Self {
        KindData::Heading(data)
    }
}

//   }}} Heading

//   ThematicBreak {{{

/// Represents a thematic break node.
#[derive(Debug, Default)]
pub struct ThematicBreak {}

impl ThematicBreak {
    /// Creates a new [`ThematicBreak`] node.
    pub fn new() -> Self {
        Self::default()
    }
}

impl NodeKind for ThematicBreak {
    fn typ(&self) -> NodeType {
        NodeType::LeafBlock
    }

    fn kind_name(&self) -> &'static str {
        "ThematicBreak"
    }
}

impl PrettyPrint for ThematicBreak {
    fn pretty_print(&self, _w: &mut dyn Write, _source: &str, _level: usize) -> fmt::Result {
        Ok(())
    }
}

impl From<ThematicBreak> for KindData {
    fn from(data: ThematicBreak) -> Self {
        KindData::ThematicBreak(data)
    }
}

//   }}} ThematicBreak

//   CodeBlock {{{

/// Kinds of code blocks.
#[derive(Debug, PartialEq, Eq, Copy, Clone)]
#[non_exhaustive]
pub enum CodeBlockKind {
    Indented,
    Fenced,
}

#[derive(Debug)]
pub(crate) struct FenceData {
    pub char: u8,
    pub indent: usize,
    pub length: usize,
}

/// Represents a code block node.
#[derive(Debug)]
pub struct CodeBlock {
    code_block_kind: CodeBlockKind,
    info: text::Value,
    fdata: Option<FenceData>,
    value: text::Lines,
}

fn is_code_block_info_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

impl CodeBlock {
    /// Creates a new [`CodeBlock`] node.
    pub fn new(code_block_kind: CodeBlockKind, info: text::Value) -> Self {
        Self {
            code_block_kind,
            info,
            fdata: None,
            value: text::Lines::default(),
        }
    }

    /// Returns the kind of the code block.
    #[inline(always)]
    pub fn code_block_kind(&self) -> CodeBlockKind {
        self.code_block_kind
    }

    /// Returns the value of the code block.
    #[inline(always)]
    pub fn value(&self) -> &text::Lines {
        &self.value
    }

    /// Sets the value of the code block.
    #[inline(always)]
    pub fn set_value(&mut self, value: impl Into<text::Lines>) {
        self.value = value.into();
    }

    pub(crate) fn fence_data(&self) -> Option<&FenceData> {
        self.fdata.as_ref()
    }

    pub(crate) fn set_fence_data(&mut self, fdata: FenceData) {
        self.fdata = Some(fdata);
    }

    /// Returns the info value of the fenced code block.
    #[inline(always)]
    pub fn info(&self) -> &text::Value {
        &self.info
    }

    /// Returns the language of the fenced code block, if specified.
    pub fn language(&self, source: &str) -> text::Value {
        if self.info.is_empty() {
            return text::Value::Empty;
        }
        let s = self.info.str(source);
        let b = s.as_bytes();
        let start = b
            .iter()
            .position(|c| !is_code_block_info_space(*c))
            .unwrap_or(b.len());
        let end = b[start..]
            .iter()
            .position(|c| is_code_block_info_space(*c))
            .map_or(b.len(), |i| start + i);
        if start == 0 && end == b.len() {
            return self.info.clone();
        }
        match &self.info {
            text::Value::Index(idx, d) => text::Value::Index(
                idx.with_start(idx.start() + start)
                    .with_stop(idx.start() + end),
                *d,
            ),
            v => text::Value::String(String::from(&s[start..end]), v.decoder()),
        }
    }
}

impl NodeKind for CodeBlock {
    fn typ(&self) -> NodeType {
        NodeType::LeafBlock
    }

    fn kind_name(&self) -> &'static str {
        "CodeBlock"
    }
}

impl PrettyPrint for CodeBlock {
    fn pretty_print(&self, w: &mut dyn Write, source: &str, level: usize) -> fmt::Result {
        writeln!(
            w,
            "{}CodeBlockKind: {}",
            pp_indent(level),
            match self.code_block_kind {
                CodeBlockKind::Indented => "Indented",
                CodeBlockKind::Fenced => "Fenced",
            }
        )?;
        writeln!(
            w,
            "{}Info: {}",
            pp_indent(level),
            match self.info.as_option() {
                Some(info) => info.str(source),
                None => Cow::Borrowed("<none>"),
            }
        )?;
        write!(w, "{}Value: ", pp_indent(level))?;
        writeln!(w, "[ ")?;
        for line in self.value.iter(source) {
            write!(w, "{}{}", pp_indent(level + 1), line)?;
        }
        writeln!(w)?;
        writeln!(w, "{}]", pp_indent(level))
    }
}

impl From<CodeBlock> for KindData {
    fn from(data: CodeBlock) -> Self {
        KindData::CodeBlock(data)
    }
}

//   }}} CodeBlock

//   Blockquote {{{

/// Represents a block quote node.
#[derive(Debug, Default)]
pub struct Blockquote {}

impl Blockquote {
    /// Creates a new [`Blockquote`] node.
    pub fn new() -> Self {
        Self::default()
    }
}

impl NodeKind for Blockquote {
    fn typ(&self) -> NodeType {
        NodeType::ContainerBlock
    }

    fn kind_name(&self) -> &'static str {
        "Blockquote"
    }
}

impl PrettyPrint for Blockquote {
    fn pretty_print(&self, _w: &mut dyn Write, _source: &str, _level: usize) -> fmt::Result {
        Ok(())
    }
}

impl From<Blockquote> for KindData {
    fn from(data: Blockquote) -> Self {
        KindData::Blockquote(data)
    }
}

//   }}} Blockquote

//   List {{{

/// Represents a list node.
#[derive(Debug, Default)]
pub struct List {
    marker: u8,

    is_tight: bool,

    start: u32,
}

impl List {
    /// Creates a new [`List`] node.
    pub fn new(marker: u8) -> Self {
        Self {
            marker,
            is_tight: true,
            start: 0,
        }
    }

    /// Returns true if this list is an ordered list.
    #[inline(always)]
    pub fn is_ordered(&self) -> bool {
        self.marker == b'.' || self.marker == b')'
    }

    /// Returns true if this list can continue with
    /// the given mark and a list type, otherwise false.
    pub fn can_continue(&self, marker: u8, is_ordered: bool) -> bool {
        marker == self.marker && is_ordered == self.is_ordered()
    }

    /// Returns the list marker character like '-', '+', ')' and '.'..
    #[inline(always)]
    pub fn marker(&self) -> u8 {
        self.marker
    }

    // Returns a true if this list is a 'tight' list.
    // See <https://spec.commonmark.org/0.30/#loose> for details.
    #[inline(always)]
    pub fn is_tight(&self) -> bool {
        self.is_tight
    }

    /// Sets whether the list is tight.
    #[inline(always)]
    pub fn set_tight(&mut self, tight: bool) {
        self.is_tight = tight;
    }

    /// Returns  an initial number of this ordered list.
    /// If this list is not an ordered list, start is 0.
    #[inline(always)]
    pub fn start(&self) -> u32 {
        self.start
    }

    /// Sets the initial number of this ordered list.
    #[inline(always)]
    pub fn set_start(&mut self, start: u32) {
        self.start = start;
    }
}

impl NodeKind for List {
    fn typ(&self) -> NodeType {
        NodeType::ContainerBlock
    }

    fn kind_name(&self) -> &'static str {
        "List"
    }
}

impl PrettyPrint for List {
    fn pretty_print(&self, w: &mut dyn Write, _source: &str, level: usize) -> fmt::Result {
        writeln!(w, "{}Marker: '{}'", pp_indent(level), self.marker() as char)?;
        writeln!(w, "{}IsTight: {}", pp_indent(level), self.is_tight())?;
        writeln!(w, "{}Start: {}", pp_indent(level), self.start())
    }
}

impl From<List> for KindData {
    fn from(data: List) -> Self {
        KindData::List(data)
    }
}

//   }}} List

//   ListItem {{{

/// Task status for list items.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Task {
    Active,
    Completed,
}

impl Display for Task {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Task::Active => write!(f, "Active"),
            Task::Completed => write!(f, "Completed"),
        }
    }
}

/// Represents a list item node.
#[derive(Debug, Default)]
pub struct ListItem {
    offset: usize,
    task: Option<Task>,
}

impl ListItem {
    /// Creates a new [`ListItem`] node.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a new [`ListItem`] with the given offset.
    pub(crate) fn with_offset(offset: usize) -> Self {
        Self { offset, task: None }
    }

    /// Returns an offset position of this item.
    #[inline(always)]
    pub(crate) fn offset(&self) -> usize {
        self.offset
    }

    /// Returns true if this item is a task.
    #[inline(always)]
    pub fn is_task(&self) -> bool {
        self.task.is_some()
    }

    /// Returns a task of this item.
    #[inline(always)]
    pub fn task(&self) -> Option<Task> {
        self.task
    }

    /// Sets a task of this item.
    #[inline(always)]
    pub fn set_task(&mut self, task: Option<Task>) {
        self.task = task;
    }
}

impl NodeKind for ListItem {
    fn typ(&self) -> NodeType {
        NodeType::ContainerBlock
    }

    fn kind_name(&self) -> &'static str {
        "ListItem"
    }
}

impl PrettyPrint for ListItem {
    fn pretty_print(&self, w: &mut dyn Write, _source: &str, level: usize) -> fmt::Result {
        if self.offset() > 0 {
            writeln!(w, "{}Offset: {}", pp_indent(level), self.offset())?;
        }
        if self.is_task() {
            writeln!(w, "{}Task: {}", pp_indent(level), self.task().unwrap())
        } else {
            Ok(())
        }
    }
}

impl From<ListItem> for KindData {
    fn from(data: ListItem) -> Self {
        KindData::ListItem(data)
    }
}

//   }}} ListItem

//   HtmlBlock {{{

/// HTMLBlockKind represents kinds of an html blocks.
/// See <https://spec.commonmark.org/0.30/#html-blocks>
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum HtmlBlockKind {
    Kind1,
    Kind2,
    Kind3,
    Kind4,
    Kind5,
    Kind6,
    Kind7,
}

impl Display for HtmlBlockKind {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            HtmlBlockKind::Kind1 => write!(f, "Kind1"),
            HtmlBlockKind::Kind2 => write!(f, "Kind2"),
            HtmlBlockKind::Kind3 => write!(f, "Kind3"),
            HtmlBlockKind::Kind4 => write!(f, "Kind4"),
            HtmlBlockKind::Kind5 => write!(f, "Kind5"),
            HtmlBlockKind::Kind6 => write!(f, "Kind6"),
            HtmlBlockKind::Kind7 => write!(f, "Kind7"),
        }
    }
}

/// Represents an HTML block node.
#[derive(Debug)]
pub struct HtmlBlock {
    html_block_kind: HtmlBlockKind,
    value: text::Lines,
}

impl HtmlBlock {
    /// Creates a new [`HtmlBlock`] with the given type.
    pub fn new(typ: HtmlBlockKind) -> Self {
        Self {
            html_block_kind: typ,
            value: text::Lines::default(),
        }
    }

    /// Returns the value of the html block.
    #[inline(always)]
    pub fn value(&self) -> &text::Lines {
        &self.value
    }

    /// Sets the value of the html block.
    #[inline(always)]
    pub fn set_value(&mut self, value: impl Into<text::Lines>) {
        self.value = value.into();
    }

    /// Returns an html block kind of this item.
    #[inline(always)]
    pub fn html_block_kind(&self) -> HtmlBlockKind {
        self.html_block_kind
    }
}

impl NodeKind for HtmlBlock {
    fn typ(&self) -> NodeType {
        NodeType::LeafBlock
    }

    fn kind_name(&self) -> &'static str {
        "HtmlBlock"
    }
}

impl PrettyPrint for HtmlBlock {
    fn pretty_print(&self, w: &mut dyn Write, source: &str, level: usize) -> fmt::Result {
        writeln!(
            w,
            "{}HtmlBlockKind: {}",
            pp_indent(level),
            self.html_block_kind()
        )?;
        write!(w, "{}Value: ", pp_indent(level))?;
        writeln!(w, "[ ")?;
        for line in self.value.iter(source) {
            write!(w, "{}{}", pp_indent(level + 1), line)?;
        }
        writeln!(w)?;
        writeln!(w, "{}]", pp_indent(level))
    }
}

impl From<HtmlBlock> for KindData {
    fn from(data: HtmlBlock) -> Self {
        KindData::HtmlBlock(data)
    }
}

//   }}} HtmlBlock

//   LinkReferenceDefinition {{{

/// Represents a link reference definition node.
#[derive(Debug)]
pub struct LinkReferenceDefinition {
    label: text::Value,
    destination: text::Value,
    title: text::Value,
}

impl LinkReferenceDefinition {
    /// Creates a new [`LinkReferenceDefinition`] node.
    pub fn new(label: impl Into<text::Value>, destination: impl Into<text::Value>) -> Self {
        Self {
            label: label.into(),
            destination: destination.into(),
            title: text::Value::Empty,
        }
    }

    /// Creates a new [`LinkReferenceDefinition`] node with a title.
    pub fn with_title(
        label: impl Into<text::Value>,
        destination: impl Into<text::Value>,
        title: impl Into<text::Value>,
    ) -> Self {
        Self {
            label: label.into(),
            destination: destination.into(),
            title: title.into(),
        }
    }

    /// Returns the label of the link reference definition.
    #[inline(always)]
    pub fn label(&self) -> &text::Value {
        &self.label
    }

    /// Returns the destination of the link reference definition.
    #[inline(always)]
    pub fn destination(&self) -> &text::Value {
        &self.destination
    }

    /// Returns the title of the link reference definition.
    #[inline(always)]
    pub fn title(&self) -> &text::Value {
        &self.title
    }
}

impl NodeKind for LinkReferenceDefinition {
    fn typ(&self) -> NodeType {
        NodeType::LeafBlock
    }

    fn kind_name(&self) -> &'static str {
        "LinkReferenceDefinition"
    }
}

impl PrettyPrint for LinkReferenceDefinition {
    fn pretty_print(&self, w: &mut dyn Write, source: &str, level: usize) -> fmt::Result {
        writeln!(w, "{}Label: {}", pp_indent(level), self.label.str(source))?;
        writeln!(
            w,
            "{}Destination: {}",
            pp_indent(level),
            self.destination.str(source)
        )?;
        writeln!(
            w,
            "{}Title: {}",
            pp_indent(level),
            self.title
                .as_option()
                .map(|t| t.str(source))
                .unwrap_or(Cow::Borrowed("<None>"))
        )
    }
}

impl From<LinkReferenceDefinition> for KindData {
    fn from(data: LinkReferenceDefinition) -> Self {
        KindData::LinkReferenceDefinition(data)
    }
}

//   }}} LinkReferenceDefinition

// GFM {{{
//   Table {{{

/// Alignment of table cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TableCellAlignment {
    Left,
    Center,
    Right,
    None,
}

impl TableCellAlignment {
    /// Returns the string representation of the alignment.
    pub fn as_str(&self) -> &'static str {
        match self {
            TableCellAlignment::Left => "left",
            TableCellAlignment::Center => "center",
            TableCellAlignment::Right => "right",
            TableCellAlignment::None => "none",
        }
    }
}

/// Represents a table node.
#[derive(Debug, Default)]
pub struct Table {}

impl Table {
    /// Creates a new [`Table`] node.
    pub fn new() -> Self {
        Self {}
    }
}

impl NodeKind for Table {
    fn typ(&self) -> NodeType {
        NodeType::ContainerBlock
    }

    fn kind_name(&self) -> &'static str {
        "Table"
    }
}

impl PrettyPrint for Table {
    fn pretty_print(&self, _w: &mut dyn Write, _source: &str, _level: usize) -> fmt::Result {
        Ok(())
    }
}

impl From<Table> for KindData {
    fn from(e: Table) -> Self {
        KindData::Table(e)
    }
}

/// Represents a table row node.
#[derive(Debug, Default)]
pub struct TableRow {}

impl TableRow {
    /// Creates a new [`TableRow`] node.
    pub fn new() -> Self {
        Self {}
    }
}

impl NodeKind for TableRow {
    fn typ(&self) -> NodeType {
        NodeType::ContainerBlock
    }

    fn kind_name(&self) -> &'static str {
        "TableRow"
    }
}

impl PrettyPrint for TableRow {
    fn pretty_print(&self, _w: &mut dyn Write, _source: &str, _level: usize) -> fmt::Result {
        Ok(())
    }
}

impl From<TableRow> for KindData {
    fn from(e: TableRow) -> Self {
        KindData::TableRow(e)
    }
}

/// Represents a table header node.
#[derive(Debug, Default)]
pub struct TableHeader {}

impl TableHeader {
    /// Creates a new [`TableHeader`] node.
    pub fn new() -> Self {
        Self {}
    }
}

impl NodeKind for TableHeader {
    fn typ(&self) -> NodeType {
        NodeType::ContainerBlock
    }

    fn kind_name(&self) -> &'static str {
        "TableHeader"
    }
}

impl PrettyPrint for TableHeader {
    fn pretty_print(&self, _w: &mut dyn Write, _source: &str, _level: usize) -> fmt::Result {
        Ok(())
    }
}

impl From<TableHeader> for KindData {
    fn from(e: TableHeader) -> Self {
        KindData::TableHeader(e)
    }
}

/// Represents a table body node.
#[derive(Debug, Default)]
pub struct TableBody {}

impl TableBody {
    /// Creates a new [`TableBody`] node.
    pub fn new() -> Self {
        Self {}
    }
}

impl NodeKind for TableBody {
    fn typ(&self) -> NodeType {
        NodeType::ContainerBlock
    }

    fn kind_name(&self) -> &'static str {
        "TableBody"
    }
}

impl PrettyPrint for TableBody {
    fn pretty_print(&self, _w: &mut dyn Write, _source: &str, _level: usize) -> fmt::Result {
        Ok(())
    }
}

impl From<TableBody> for KindData {
    fn from(e: TableBody) -> Self {
        KindData::TableBody(e)
    }
}

/// Represents a table cell node.
#[derive(Debug)]
pub struct TableCell {
    alignment: TableCellAlignment,
}

impl Default for TableCell {
    fn default() -> Self {
        Self {
            alignment: TableCellAlignment::None,
        }
    }
}

impl TableCell {
    /// Creates a new [`TableCell`] node with no alignment.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a new [`TableCell`] with the given alignment.
    pub fn with_alignment(alignment: TableCellAlignment) -> Self {
        Self { alignment }
    }

    /// Returns the alignment of the table cell.
    #[inline(always)]
    pub fn alignment(&self) -> TableCellAlignment {
        self.alignment
    }
}

impl NodeKind for TableCell {
    fn typ(&self) -> NodeType {
        NodeType::ContainerBlock
    }

    fn kind_name(&self) -> &'static str {
        "TableCell"
    }
}

impl PrettyPrint for TableCell {
    fn pretty_print(&self, w: &mut dyn Write, _source: &str, level: usize) -> fmt::Result {
        writeln!(w, "{}Alignment: {:?}", pp_indent(level), self.alignment,)
    }
}

impl From<TableCell> for KindData {
    fn from(e: TableCell) -> Self {
        KindData::TableCell(e)
    }
}

//   }}} Table
// }}} GFM

// }}} Blocks

// Inlines {{{

//   Text {{{

bitflags! {
    /// Qualifiers for textual nodes.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub struct TextQualifier: u16 {
        /// Indicates given text has soft line break at the end.
        const SOFT_LINE_BREAK = 1 << 0;

        /// Indicates given text has hard line break at the end.
        const HARD_LINE_BREAK = 1 << 1;

        /// Indicates given text is temporary and might be removed
        /// later during processing.
        const TEMP = 1 << 2;
    }
}

/// Represents a text node in the document.
#[derive(Debug)]
pub struct Text {
    value: text::Value,

    qualifiers: TextQualifier,
}

impl Text {
    /// Creates a new [`Text`] node with the given textual content.
    pub fn new(textual: impl Into<text::Value>) -> Self {
        let qualifiers = TextQualifier::default();
        Self {
            value: textual.into(),
            qualifiers,
        }
    }

    /// Creates a new [`Text`] node with the given textual content and qualifiers.
    pub fn with_qualifiers(textual: impl Into<text::Value>, qualifiers: TextQualifier) -> Self {
        Self {
            value: textual.into(),
            qualifiers,
        }
    }

    /// Returns the index of the textual content of this text, if it is an index.
    #[inline(always)]
    pub fn index(&self) -> Option<&text::Index> {
        match &self.value {
            text::Value::Index(idx, _) => Some(idx),
            _ => None,
        }
    }

    /// Sets the textual content of this text.
    #[inline(always)]
    pub fn set(&mut self, value: impl Into<text::Value>) {
        self.value = value.into();
    }

    /// Adds the qualifiers to this text.
    #[inline(always)]
    pub fn add_qualifiers(&mut self, qualifiers: TextQualifier) {
        self.qualifiers |= qualifiers;
    }

    /// Returns true if this text has given qualifiers.
    #[inline(always)]
    pub fn has_qualifiers(&self, qualifiers: TextQualifier) -> bool {
        self.qualifiers.contains(qualifiers)
    }

    /// Returns the value of this text.
    #[inline(always)]
    pub fn value(&self) -> &text::Value {
        &self.value
    }
}

impl NodeKind for Text {
    fn typ(&self) -> NodeType {
        NodeType::Inline
    }

    fn kind_name(&self) -> &'static str {
        "Text"
    }
}

impl PrettyPrint for Text {
    fn pretty_print(&self, w: &mut dyn Write, source: &str, level: usize) -> fmt::Result {
        writeln!(w, "{}Qualifiers: {:?}", pp_indent(level), self.qualifiers)?;
        writeln!(
            w,
            "{}Content: '{}'",
            pp_indent(level),
            self.value.str(source)
        )
    }
}

impl InlineChars for Text {
    fn first_char(&self, _node: &Node, _arena: &Arena, source: &str) -> Option<char> {
        self.value().value(source).chars().next()
    }

    fn last_char(&self, _node: &Node, _arena: &Arena, source: &str) -> Option<char> {
        self.value().value(source).chars().next_back()
    }
}

impl From<Text> for KindData {
    fn from(data: Text) -> Self {
        KindData::Text(data)
    }
}

//   }}} Text

//   CodeSpan {{{

/// Represents an inline code span in the document.
#[derive(Debug)]
pub struct CodeSpan {
    value: text::Value,
}

impl CodeSpan {
    /// Creates a new empty [`CodeSpan`] node.
    pub fn empty() -> Self {
        Self {
            value: text::Value::Empty,
        }
    }

    /// Creates a new [`CodeSpan`] node from the given indices.
    pub fn from_indices(indices: impl Into<TinyVec<text::Index>>) -> Self {
        Self {
            value: text::CodeSpanValue::from_indices(indices).into(),
        }
    }

    /// Creates a new [`CodeSpan`] node from the given string.
    pub fn from_string(value: impl Into<String>) -> Self {
        Self {
            value: text::CodeSpanValue::from_string(value).into(),
        }
    }

    pub(crate) fn indices(&self) -> Option<&[text::Index]> {
        match &self.value {
            text::Value::CodeSpan(c) => c.indices(),
            _ => None,
        }
    }

    /// Returns the value of this code span.
    /// [`text::Value::value`] returns a normalized value: newline characters are replaced
    /// with space characters.
    pub fn value(&self) -> &text::Value {
        &self.value
    }
}

impl NodeKind for CodeSpan {
    fn typ(&self) -> NodeType {
        NodeType::Inline
    }

    fn kind_name(&self) -> &'static str {
        "CodeSpan"
    }
}

impl PrettyPrint for CodeSpan {
    fn pretty_print(&self, _w: &mut dyn Write, _source: &str, _level: usize) -> fmt::Result {
        Ok(())
    }
}

impl InlineChars for CodeSpan {
    fn first_char(&self, _node: &Node, _arena: &Arena, source: &str) -> Option<char> {
        self.value().value(source).chars().next()
    }

    fn last_char(&self, _node: &Node, _arena: &Arena, source: &str) -> Option<char> {
        self.value().value(source).chars().next_back()
    }
}

impl From<CodeSpan> for KindData {
    fn from(data: CodeSpan) -> Self {
        KindData::CodeSpan(data)
    }
}

//   }}} CodeSpan

//   Emphasis {{{

/// Represents an emphasis node in the document.
#[derive(Debug, Default)]
pub struct Emphasis {}

impl Emphasis {
    /// Creates a new Emphasis.
    pub fn new() -> Self {
        Self {}
    }
}

impl NodeKind for Emphasis {
    fn typ(&self) -> NodeType {
        NodeType::Inline
    }

    fn kind_name(&self) -> &'static str {
        "Emphasis"
    }
}

impl PrettyPrint for Emphasis {
    fn pretty_print(&self, _w: &mut dyn Write, _source: &str, _level: usize) -> fmt::Result {
        Ok(())
    }
}

impl InlineChars for Emphasis {}

impl From<Emphasis> for KindData {
    fn from(data: Emphasis) -> Self {
        KindData::Emphasis(data)
    }
}

//   }}} Emphasis

//   Strong {{{

/// Represents a strong node in the document.
#[derive(Debug, Default)]
pub struct Strong {}

impl Strong {
    /// Creates a new Strong.
    pub fn new() -> Self {
        Self {}
    }
}

impl NodeKind for Strong {
    fn typ(&self) -> NodeType {
        NodeType::Inline
    }

    fn kind_name(&self) -> &'static str {
        "Strong"
    }
}

impl PrettyPrint for Strong {
    fn pretty_print(&self, _w: &mut dyn Write, _source: &str, _level: usize) -> fmt::Result {
        Ok(())
    }
}

impl InlineChars for Strong {}

impl From<Strong> for KindData {
    fn from(data: Strong) -> Self {
        KindData::Strong(data)
    }
}

//   }}} Strong

//   Link {{{

/// Kinds of links.
#[derive(Debug)]
#[non_exhaustive]
pub enum LinkKind {
    Inline,
    Reference(LinkReference),
    Auto(AutoLink),
}

/// Kinds of link references.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LinkReferenceKind {
    Full,
    Collapsed,
    Shortcut,
}

/// Represents a link reference in the document.
#[derive(Debug)]
pub struct LinkReference {
    value: text::Value,
    link_reference_kind: LinkReferenceKind,
}

impl LinkReference {
    /// Returns the reference value of this link reference.
    #[inline(always)]
    pub fn value(&self) -> &text::Value {
        &self.value
    }

    /// Returns the kind of this link reference.
    #[inline(always)]
    pub fn link_reference_kind(&self) -> LinkReferenceKind {
        self.link_reference_kind
    }
}

/// Represents an auto link in the document.
#[derive(Debug)]
pub struct AutoLink {
    text: text::Value,
}

impl AutoLink {
    /// Returns the auto link text of this auto link.
    #[inline(always)]
    pub fn text(&self) -> &text::Value {
        &self.text
    }
}

/// Represents a link in the document.
#[derive(Debug)]
pub struct Link {
    destination: text::Value,

    title: text::Value,

    link_kind: LinkKind,
}

impl Link {
    /// Creates a new inline link with the given destination.
    pub fn inline(destination: impl Into<text::Value>) -> Self {
        Self {
            destination: destination.into(),
            title: text::Value::Empty,
            link_kind: LinkKind::Inline,
        }
    }

    /// Creates a new inline link with the given destination and title.
    pub fn inline_with_title(
        destination: impl Into<text::Value>,
        title: impl Into<text::Value>,
    ) -> Self {
        Self {
            destination: destination.into(),
            title: title.into(),
            link_kind: LinkKind::Inline,
        }
    }

    /// Creates a new reference link with the given destination and reference value.
    pub fn reference(
        destination: impl Into<text::Value>,
        value: impl Into<text::Value>,
        reference_kind: LinkReferenceKind,
    ) -> Self {
        Self {
            destination: destination.into(),
            title: text::Value::Empty,
            link_kind: LinkKind::Reference(LinkReference {
                value: value.into(),
                link_reference_kind: reference_kind,
            }),
        }
    }

    /// Creates a new reference link with the given destination, reference value and title.
    pub fn reference_with_title(
        destination: impl Into<text::Value>,
        value: impl Into<text::Value>,
        reference_kind: LinkReferenceKind,
        title: impl Into<text::Value>,
    ) -> Self {
        Self {
            destination: destination.into(),
            title: title.into(),
            link_kind: LinkKind::Reference(LinkReference {
                value: value.into(),
                link_reference_kind: reference_kind,
            }),
        }
    }

    /// Creates a new auto link with the given destination and auto link text.
    pub fn auto(destination: impl Into<text::Value>, text: impl Into<text::Value>) -> Self {
        Self {
            destination: destination.into(),
            title: text::Value::Empty,
            link_kind: LinkKind::Auto(AutoLink { text: text.into() }),
        }
    }

    /// Returns the destination of the link.
    #[inline(always)]
    pub fn destination(&self) -> &text::Value {
        &self.destination
    }

    /// Returns the title of the link.
    #[inline(always)]
    pub fn title(&self) -> &text::Value {
        &self.title
    }

    /// Returns the kind of this link.
    #[inline(always)]
    pub fn link_kind(&self) -> &LinkKind {
        &self.link_kind
    }
}

impl NodeKind for Link {
    fn typ(&self) -> NodeType {
        NodeType::Inline
    }

    fn kind_name(&self) -> &'static str {
        "Link"
    }
}

impl PrettyPrint for Link {
    fn pretty_print(&self, w: &mut dyn Write, source: &str, level: usize) -> fmt::Result {
        match self.link_kind() {
            LinkKind::Inline => writeln!(w, "{}LinkKind: Inline", pp_indent(level))?,
            LinkKind::Reference(reference) => {
                writeln!(w, "{}LinkKind: Reference", pp_indent(level))?;
                writeln!(
                    w,
                    "{}ReferenceLabel: {}",
                    pp_indent(level),
                    reference.value.str(source)
                )?;
                writeln!(
                    w,
                    "{}ReferenceKind: {:?}",
                    pp_indent(level),
                    reference.link_reference_kind
                )?;
            }
            LinkKind::Auto(auto) => {
                writeln!(w, "{}LinkKind: Auto", pp_indent(level))?;
                writeln!(
                    w,
                    "{}AutoLinkText: {}",
                    pp_indent(level),
                    auto.text.str(source)
                )?;
            }
        }
        writeln!(
            w,
            "{}Destination: {}",
            pp_indent(level),
            self.destination.str(source)
        )?;
        if let Some(title) = self.title.as_option() {
            writeln!(w, "{}Title: {}", pp_indent(level), title.str(source))?;
        }
        Ok(())
    }
}

impl InlineChars for Link {
    fn first_char(&self, node: &Node, arena: &Arena, source: &str) -> Option<char> {
        match &self.link_kind {
            LinkKind::Auto(auto) => auto.text.value(source).chars().next(),
            _ => node.first_char_of_children(arena, source),
        }
    }

    fn last_char(&self, node: &Node, arena: &Arena, source: &str) -> Option<char> {
        match &self.link_kind {
            LinkKind::Auto(auto) => auto.text.value(source).chars().next_back(),
            _ => node.last_char_of_children(arena, source),
        }
    }
}

impl From<Link> for KindData {
    fn from(data: Link) -> Self {
        KindData::Link(data)
    }
}

//   }}} Link

//   Image {{{

/// Represents an image in the document.
#[derive(Debug)]
pub struct Image {
    destination: text::Value,

    title: text::Value,

    link_kind: LinkKind,
}

impl Image {
    pub(crate) fn from_link(link: Link) -> Self {
        Self {
            destination: link.destination,
            title: link.title,
            link_kind: link.link_kind,
        }
    }

    /// Creates a new inline image with the given destination.
    pub fn inline(destination: impl Into<text::Value>) -> Self {
        Self {
            destination: destination.into(),
            title: text::Value::Empty,
            link_kind: LinkKind::Inline,
        }
    }

    /// Creates a new inline image with the given destination and title.
    pub fn inline_with_title(
        destination: impl Into<text::Value>,
        title: impl Into<text::Value>,
    ) -> Self {
        Self {
            destination: destination.into(),
            title: title.into(),
            link_kind: LinkKind::Inline,
        }
    }

    /// Creates a new reference image with the given destination and reference value.
    pub fn reference(
        destination: impl Into<text::Value>,
        value: impl Into<text::Value>,
        reference_kind: LinkReferenceKind,
    ) -> Self {
        Self {
            destination: destination.into(),
            title: text::Value::Empty,
            link_kind: LinkKind::Reference(LinkReference {
                value: value.into(),
                link_reference_kind: reference_kind,
            }),
        }
    }

    /// Creates a new reference image with the given destination, reference value and title.
    pub fn reference_with_title(
        destination: impl Into<text::Value>,
        value: impl Into<text::Value>,
        reference_kind: LinkReferenceKind,
        title: impl Into<text::Value>,
    ) -> Self {
        Self {
            destination: destination.into(),
            title: title.into(),
            link_kind: LinkKind::Reference(LinkReference {
                value: value.into(),
                link_reference_kind: reference_kind,
            }),
        }
    }

    /// Returns the destination of the link.
    #[inline(always)]
    pub fn destination(&self) -> &text::Value {
        &self.destination
    }

    /// Returns the title of the link.
    #[inline(always)]
    pub fn title(&self) -> &text::Value {
        &self.title
    }

    /// Returns the link kind of this image.
    #[inline(always)]
    pub fn link_kind(&self) -> &LinkKind {
        &self.link_kind
    }
}

impl NodeKind for Image {
    fn typ(&self) -> NodeType {
        NodeType::Inline
    }

    fn kind_name(&self) -> &'static str {
        "Image"
    }
}

impl PrettyPrint for Image {
    fn pretty_print(&self, w: &mut dyn Write, source: &str, level: usize) -> fmt::Result {
        writeln!(
            w,
            "{}Destination: {}",
            pp_indent(level),
            self.destination.str(source)
        )?;
        if let Some(title) = self.title.as_option() {
            writeln!(w, "{}Title: {}", pp_indent(level), title.str(source))?;
        }
        Ok(())
    }
}

impl InlineChars for Image {}

impl From<Image> for KindData {
    fn from(data: Image) -> Self {
        KindData::Image(data)
    }
}

//   }}} Image

//   RawHtml {{{

/// Represents an inline raw HTML node.
#[derive(Debug)]
pub struct RawHtml {
    value: text::Value,
}

impl RawHtml {
    /// Creates a new RawHtml
    pub fn new(value: text::Value) -> Self {
        Self { value }
    }

    /// Returns the value of this raw HTML.
    #[inline(always)]
    pub fn value(&self) -> &text::Value {
        &self.value
    }

    /// Returns the string representation of this raw HTML.
    pub fn str<'a>(&'a self, source: &'a str) -> Cow<'a, str> {
        self.value.str(source)
    }

    /// Returns the bytes of this raw HTML.
    pub fn bytes<'a>(&'a self, source: &'a str) -> Cow<'a, [u8]> {
        self.value.bytes(source)
    }
}

impl NodeKind for RawHtml {
    fn typ(&self) -> NodeType {
        NodeType::Inline
    }

    fn kind_name(&self) -> &'static str {
        "RawHtml"
    }
}

impl PrettyPrint for RawHtml {
    fn pretty_print(&self, w: &mut dyn Write, source: &str, level: usize) -> fmt::Result {
        writeln!(w, "{}Value: {}", pp_indent(level), self.str(source))?;
        Ok(())
    }
}

impl InlineChars for RawHtml {
    fn first_char(&self, _node: &Node, _arena: &Arena, _source: &str) -> Option<char> {
        Some('<')
    }

    fn last_char(&self, _node: &Node, _arena: &Arena, _source: &str) -> Option<char> {
        Some('>')
    }
}

impl From<RawHtml> for KindData {
    fn from(data: RawHtml) -> Self {
        KindData::RawHtml(data)
    }
}

//   }}} RawHtml

// GFM {{{

/// Represents a strikethrough node.
#[derive(Debug, Default)]
pub struct Strikethrough {}

impl Strikethrough {
    /// Creates a new Strikethrough node.
    pub fn new() -> Self {
        Self {}
    }
}

impl NodeKind for Strikethrough {
    fn typ(&self) -> NodeType {
        NodeType::Inline
    }

    fn kind_name(&self) -> &'static str {
        "Strikethrough"
    }
}

impl PrettyPrint for Strikethrough {
    fn pretty_print(&self, _w: &mut dyn Write, _source: &str, _level: usize) -> fmt::Result {
        Ok(())
    }
}

impl InlineChars for Strikethrough {}

impl From<Strikethrough> for KindData {
    fn from(e: Strikethrough) -> Self {
        KindData::Strikethrough(e)
    }
}
// }}} GFM

// }}} Inlines

// ExtensionData {{{

/// A composite trait for nodes will be added from outside of this library.
pub trait ExtensionData: Debug + PrettyPrint + InlineChars + NodeKind + Any {
    fn as_any(&self) -> &dyn Any;
}

impl<T: PrettyPrint + InlineChars + NodeKind + Debug + Any> ExtensionData for T {
    fn as_any(&self) -> &dyn Any {
        self
    }
}
// }}}
