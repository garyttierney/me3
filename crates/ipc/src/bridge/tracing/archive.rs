use std::{num::NonZeroU64, sync::OnceLock};

use rkyv::{
    with::{InlineAsBox, MapNiche},
    Archive, Serialize,
};
use tracing::field::Visit;
use tracing_core::identify_callsite;
use tracing_subscriber::field::RecordFields;

pub type CallsiteId = u32;

pub type SpanId = NonZeroU64;

#[derive(Clone, Debug, Archive, Serialize)]
pub struct Metadata<'a> {
    name: InlineStr<'a>,
    target: InlineStr<'a>,
    level: Level,
    module_path: InlineOptionStr<'a>,
    file: InlineOptionStr<'a>,
    line: Option<u32>,
    fields: FieldSet<'a>,
    kind: Kind,
}

#[derive(Clone, Debug, Archive, Serialize)]
pub struct Attributes<'a, 'bump> {
    pub values: ValueSet<'a, 'bump>,
    parent: Parent,
    pub callsite_id: CallsiteId,
}

pub type Record<'a, 'bump> = ValueSet<'a, 'bump>;

pub type Event<'a, 'bump> = Attributes<'a, 'bump>;

#[derive(Clone, Debug, Archive, Serialize)]
pub struct FieldSet<'a> {
    names: InlineRef<'a, [InlineStr<'a>]>,
    pub callsite_id: CallsiteId,
}

#[derive(Clone, Debug, Archive, Serialize)]
pub struct ValueSet<'a, 'bump> {
    values: InlineRef<'a, [(Field, InlineStr<'bump>)]>,
    pub callsite_id: CallsiteId,
}

#[derive(Clone, Copy, Debug, Archive, Serialize)]
pub struct Field {
    index: u32,
    pub callsite_id: CallsiteId,
}

#[derive(Debug, Archive, Serialize)]
#[repr(transparent)]
struct InlineRef<'a, T: ?Sized + 'a>(#[rkyv(with = InlineAsBox)] &'a T);

type InlineStr<'a> = InlineRef<'a, str>;

#[derive(Clone, Copy, Debug, Archive, Serialize)]
#[repr(transparent)]
struct InlineOptionStr<'a>(#[rkyv(with = MapNiche<InlineAsBox>)] Option<&'a str>);

#[derive(Clone, Copy, Debug, Archive, Serialize)]
#[rkyv(derive(Clone, Copy))]
pub enum Level {
    Trace = 0,
    Debug = 1,
    Info = 2,
    Warn = 3,
    Error = 4,
}

#[derive(Clone, Copy, Debug, Archive, Serialize)]
#[rkyv(derive(Clone, Copy))]
pub enum Kind {
    Event = 0,
    Span = 1,
}

#[derive(Clone, Copy, Debug, Archive, Serialize)]
#[rkyv(derive(Clone, Copy))]
pub enum Parent {
    Root,
    Explicit(SpanId),
}

#[derive(Debug)]
pub struct ValueSetVisitor<'a, 'bump, R> {
    bump: &'bump bumpalo::Bump,
    buf: bumpalo::collections::Vec<'bump, (Field, InlineStr<'bump>)>,
    callsite: Option<&'a Metadata<'a>>,
    resolver: R,
}

pub trait CallsiteResolver {
    fn resolve_callsite(
        &mut self,
        callsite: tracing::callsite::Identifier,
    ) -> Option<&'static Metadata<'static>>;

    fn register_callsite(
        &mut self,
        metadata: &'static tracing::Metadata<'static>,
    ) -> &'static Metadata<'static>;
}

pub trait RecordFieldsExt: RecordFields {
    fn len(&self) -> usize;
}

impl<'a> Metadata<'a> {
    pub fn from_tracing(
        metadata: &'a tracing::Metadata<'a>,
        field_names: &'a [&'a str],
        callsite_id: CallsiteId,
    ) -> Self {
        let kind = match (metadata.is_event(), metadata.is_span()) {
            (true, false) => Kind::Event,
            (false, true) => Kind::Span,
            _ => unreachable!(),
        };

        // SAFETY: transmute to transparent wrapper.
        let names = unsafe { InlineRef(field_names.align_to::<InlineStr>().1) };
        let fields = FieldSet { names, callsite_id };

        Self {
            name: InlineRef(metadata.name()),
            target: InlineRef(metadata.target()),
            level: (*metadata.level()).into(),
            module_path: InlineOptionStr(metadata.module_path()),
            file: InlineOptionStr(metadata.file()),
            line: metadata.line(),
            fields,
            kind,
        }
    }

    pub fn field_names(metadata: &'a tracing::Metadata<'a>) -> Box<[&'a str]> {
        metadata
            .fields()
            .iter()
            .map(|field| field.name())
            .collect::<Vec<_>>()
            .into_boxed_slice()
    }

    pub fn callsite_id(&self) -> CallsiteId {
        self.fields.callsite_id
    }
}

impl ArchivedMetadata<'_> {
    pub fn leak(&self) -> &'static tracing::Metadata<'static> {
        struct Callsite(OnceLock<tracing::Metadata<'static>>);

        impl tracing::Callsite for Callsite {
            fn set_interest(&self, _interest: tracing_core::Interest) {}

            fn metadata(&self) -> &tracing::Metadata<'_> {
                self.0.wait()
            }
        }

        let callsite = Box::leak(Box::new(Callsite(OnceLock::new()))) as &Callsite;

        let names = self
            .fields
            .names
            .0
            .iter()
            .map(|name| name.leak())
            .collect::<Vec<_>>()
            .into_boxed_slice();

        let fields = tracing::field::FieldSet::new(Box::leak(names), identify_callsite!(callsite));

        let metadata = tracing::Metadata::new(
            self.name.leak(),
            self.target.leak(),
            self.level.into(),
            self.file.leak(),
            self.line.as_ref().map(|line| line.to_native()),
            self.module_path.leak(),
            fields,
            self.kind.into(),
        );

        callsite.0.get_or_init(|| metadata)
    }

    pub fn callsite_id(&self) -> CallsiteId {
        self.fields.callsite_id.to_native()
    }

    pub fn name(&self) -> &str {
        &self.name.0
    }
}

impl ArchivedAttributes<'_, '_> {
    pub fn field_values<'bump>(
        &self,
        bump: &'bump bumpalo::Bump,
    ) -> bumpalo::collections::Vec<'bump, (usize, &str)> {
        self.values.field_values(bump)
    }

    pub fn parent(&self) -> Option<SpanId> {
        match self.parent {
            ArchivedParent::Root => None,
            ArchivedParent::Explicit(parent) => Some(parent.to_native()),
        }
    }
}

impl ArchivedValueSet<'_, '_> {
    pub fn field_values<'bump>(
        &self,
        bump: &'bump bumpalo::Bump,
    ) -> bumpalo::collections::Vec<'bump, (usize, &str)> {
        bumpalo::collections::Vec::from_iter_in(
            self.values
                .0
                .iter()
                .map(|value| (value.0.index.to_native() as usize, &*value.1 .0)),
            bump,
        )
    }
}

impl<'a, 'bump, R: CallsiteResolver> ValueSetVisitor<'a, 'bump, R> {
    pub fn new(resolver: R, bump: &'bump bumpalo::Bump) -> Self {
        Self {
            buf: bumpalo::vec![in bump],
            bump,
            callsite: None,
            resolver,
        }
    }

    pub fn record_attributes(
        &'a mut self,
        attributes: &tracing::span::Attributes<'_>,
    ) -> Attributes<'a, 'bump> {
        let callsite = self.resolver.register_callsite(attributes.metadata());

        let values = self
            .record_fields(attributes, Some(callsite))
            .expect("failed to record fields with explicit callsite?");

        Attributes {
            values,
            parent: Parent::of_attributes(attributes),
            callsite_id: callsite.callsite_id(),
        }
    }

    pub fn record_event(&'a mut self, event: &tracing::Event<'_>) -> Event<'a, 'bump> {
        let callsite = self.resolver.register_callsite(event.metadata());

        let values = self
            .record_fields(event, Some(callsite))
            .expect("failed to record fields with explicit callsite?");

        Event {
            values,
            parent: Parent::of_event(event),
            callsite_id: callsite.callsite_id(),
        }
    }

    pub fn record_fields(
        &'a mut self,
        fields: &impl RecordFieldsExt,
        callsite: Option<&'a Metadata<'a>>,
    ) -> Option<ValueSet<'a, 'bump>> {
        self.buf.clear();
        self.callsite = callsite;

        let len = fields.len();
        let capacity = self.buf.capacity();

        if capacity < len {
            self.buf.reserve(len - capacity);
        }

        fields.record(self);

        Some(ValueSet {
            values: InlineRef(&self.buf),
            callsite_id: self.callsite?.callsite_id(),
        })
    }
}

impl<R: CallsiteResolver> Visit for ValueSetVisitor<'_, '_, R> {
    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        self.record_debug(field, &tracing::field::display(value));
    }

    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn core::fmt::Debug) {
        let callsite_id = match &mut self.callsite {
            Some(callsite) => callsite.callsite_id(),
            none if let Some(callsite) = self.resolver.resolve_callsite(field.callsite()) => {
                none.insert(callsite).callsite_id()
            }
            _ => return,
        };

        let field = Field {
            index: field.index() as u32,
            callsite_id,
        };

        self.buf.push((
            field,
            InlineRef(bumpalo::format!(in self.bump, "{:?}", value).into_bump_str()),
        ));
    }
}

impl ArchivedInlineRef<'_, str> {
    fn leak(&self) -> &'static str {
        Box::leak(Box::from(&*self.0))
    }
}

impl ArchivedInlineOptionStr<'_> {
    fn leak(&self) -> Option<&'static str> {
        self.0.as_deref().map(|s| Box::leak(s.into()) as &str)
    }
}

impl Parent {
    fn of_attributes(attrs: &tracing::span::Attributes<'_>) -> Self {
        Self::from_parts(attrs.is_root(), attrs.is_contextual(), attrs.parent())
    }

    fn of_event(event: &tracing::Event<'_>) -> Self {
        Self::from_parts(event.is_root(), event.is_contextual(), event.parent())
    }

    fn from_parts(
        is_root: bool,
        is_contextual: bool,
        explicit: Option<&tracing::span::Id>,
    ) -> Self {
        if !is_root
            && is_contextual
            && let Some(parent) = tracing::span::Span::current().id()
        {
            Parent::Explicit(parent.into_non_zero_u64())
        } else if !is_root && let Some(parent) = explicit {
            Parent::Explicit(parent.into_non_zero_u64())
        } else {
            Parent::Root
        }
    }
}

impl From<tracing::Level> for Level {
    fn from(level: tracing::Level) -> Self {
        match level {
            tracing::Level::TRACE => Self::Trace,
            tracing::Level::DEBUG => Self::Debug,
            tracing::Level::INFO => Self::Info,
            tracing::Level::WARN => Self::Warn,
            tracing::Level::ERROR => Self::Error,
        }
    }
}

impl From<ArchivedLevel> for tracing::Level {
    fn from(level: ArchivedLevel) -> Self {
        match level {
            ArchivedLevel::Trace => Self::TRACE,
            ArchivedLevel::Debug => Self::DEBUG,
            ArchivedLevel::Info => Self::INFO,
            ArchivedLevel::Warn => Self::WARN,
            ArchivedLevel::Error => Self::ERROR,
        }
    }
}

impl From<ArchivedKind> for tracing::metadata::Kind {
    fn from(kind: ArchivedKind) -> Self {
        match kind {
            ArchivedKind::Event => tracing::metadata::Kind::EVENT,
            ArchivedKind::Span => tracing::metadata::Kind::SPAN,
        }
    }
}

impl<T: ?Sized> Clone for InlineRef<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: ?Sized> Copy for InlineRef<'_, T> {}

impl RecordFieldsExt for tracing::span::Attributes<'_> {
    fn len(&self) -> usize {
        self.values().len()
    }
}

impl RecordFieldsExt for tracing::Event<'_> {
    fn len(&self) -> usize {
        self.fields().count()
    }
}

impl RecordFieldsExt for tracing::span::Record<'_> {
    fn len(&self) -> usize {
        self.len()
    }
}
