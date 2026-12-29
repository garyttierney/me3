use std::{
    cell::RefCell,
    debug_assert_matches, env, hint,
    mem::DropGuard,
    num::NonZeroU64,
    sync::{atomic::Ordering, RwLock},
};

use rkyv::{with::Inline, Archive, Serialize};
use rustc_hash::{FxBuildHasher, FxHashMap};
use tracing::{
    callsite, dispatcher, level_filters::LevelFilter, span, subscriber::Interest, trace, warn,
    Event, Metadata, Subscriber,
};
use tracing_subscriber::util::SubscriberInitExt;

use crate::{
    bridge::{
        tracing::archive::{CallsiteResolver, ValueSetVisitor},
        BridgeToParent,
    },
    message::MsgToParent,
};

mod archive;

#[derive(Debug)]
pub struct Forwarder {
    parent: Option<span::Id>,
    span_id_map: FxHashMap<NonZeroU64, Option<span::Id>>,
    metadata: Vec<Option<(&'static tracing::Metadata<'static>, Interest)>>,
    bump: bumpalo::Bump,
}

#[derive(Clone, Debug, Archive, Serialize)]
pub enum SubscriberMsg<'a, 'bump> {
    RegisterCallsite(#[rkyv(with = Inline)] &'a archive::Metadata<'a>),
    NewSpan {
        span: archive::SpanId,
        attributes: archive::Attributes<'a, 'bump>,
    },
    Record {
        span: archive::SpanId,
        values: archive::Record<'a, 'bump>,
    },
    RecordFollowsFrom {
        span: archive::SpanId,
        follows: archive::SpanId,
    },
    Event(archive::Event<'a, 'bump>),
    Enter(archive::SpanId),
    Exit(archive::SpanId),
    CloneSpan {
        old_span: archive::SpanId,
        new_span: archive::SpanId,
    },
    TryClose(archive::SpanId),
}

impl Forwarder {
    pub fn new(parent: Option<span::Id>) -> Self {
        Self {
            parent,
            span_id_map: FxHashMap::with_hasher(FxBuildHasher),
            metadata: Vec::new(),
            bump: bumpalo::Bump::new(),
        }
    }

    pub fn forward_to_subscriber(&mut self, msg: &ArchivedSubscriberMsg<'_, '_>) {
        dispatcher::get_default(|dispatcher| match msg {
            ArchivedSubscriberMsg::RegisterCallsite(metadata) => {
                self.register_callsite(metadata, dispatcher);
            }
            ArchivedSubscriberMsg::NewSpan { span, attributes } => {
                self.new_span(span, attributes, dispatcher);
            }
            ArchivedSubscriberMsg::Record { span, values } => {
                self.record(span, values, dispatcher);
            }
            ArchivedSubscriberMsg::RecordFollowsFrom { span, follows } => {
                self.record_follows_from(span, follows, dispatcher);
            }
            ArchivedSubscriberMsg::Event(event) => {
                self.event(event, dispatcher);
            }
            ArchivedSubscriberMsg::Enter(span) => {
                self.with_id(span, |span| dispatcher.enter(&span));
            }
            ArchivedSubscriberMsg::Exit(span) => {
                self.with_id(span, |span| dispatcher.exit(&span));
            }
            ArchivedSubscriberMsg::CloneSpan { old_span, new_span } => {
                let new_id = self.with_id(old_span, |span| dispatcher.clone_span(&span));
                self.insert_id(new_span, new_id);
            }
            ArchivedSubscriberMsg::TryClose(span) => {
                if let Some(true) = self.with_id(span, |span| dispatcher.try_close(span)) {
                    self.remove_id(span);
                }
            }
        });
    }

    fn with_id<T>(
        &self,
        raw_id: &<archive::SpanId as Archive>::Archived,
        f: impl FnOnce(span::Id) -> T,
    ) -> Option<T> {
        if let Some(span) = self.span_id_map.get(&raw_id.to_native()) {
            Some(f(span.clone()?))
        } else {
            warn!(id = raw_id.to_native(), "span does not exist");
            None
        }
    }

    fn insert_id(&mut self, raw_id: &<archive::SpanId as Archive>::Archived, id: Option<span::Id>) {
        if self.span_id_map.insert(raw_id.to_native(), id).is_some() {
            warn!(id = raw_id.to_native(), "span id collision");
        };
    }

    fn remove_id(&mut self, raw_id: &<archive::SpanId as Archive>::Archived) {
        if self.span_id_map.remove(&raw_id.to_native()).is_none() {
            warn!(id = raw_id.to_native(), "span does not exist");
        };
    }

    fn get_callsite(
        &self,
        callsite_id: &<archive::CallsiteId as Archive>::Archived,
    ) -> Option<(&'static tracing::Metadata<'static>, Interest)> {
        let callsite = self.metadata.get(callsite_id.to_native() as usize)?.clone();
        if callsite.is_none() {
            warn!(id = callsite_id.to_native(), "callsite does not exist");
        }
        callsite
    }

    fn is_enabled(
        &self,
        callsite_id: &<archive::CallsiteId as Archive>::Archived,
        dispatcher: &tracing::Dispatch,
    ) -> bool {
        let Some((metadata, interest)) = self.get_callsite(callsite_id) else {
            return false;
        };

        if interest.is_always() {
            true
        } else if interest.is_sometimes() {
            dispatcher.enabled(metadata)
        } else {
            false
        }
    }

    fn register_callsite(
        &mut self,
        metadata: &archive::ArchivedMetadata<'_>,
        dispatcher: &tracing::Dispatch,
    ) {
        let callsite_id = metadata.callsite_id() as usize;

        trace!(
            id = callsite_id,
            name = metadata.name(),
            "registering callsite",
        );

        if self.metadata.len() <= callsite_id {
            self.metadata.resize(callsite_id + 1, None);
        }

        let metadata = metadata.leak();
        let interest = dispatcher.register_callsite(metadata);

        if self.metadata[callsite_id].is_some() {
            warn!(id = callsite_id, "callsite id collision");
        }

        self.metadata[callsite_id] = Some((metadata, interest));
    }

    fn new_span(
        &mut self,
        raw_id: &<archive::SpanId as Archive>::Archived,
        attributes: &archive::ArchivedAttributes<'_, '_>,
        dispatcher: &tracing::Dispatch,
    ) {
        if !self.is_enabled(&attributes.callsite_id, dispatcher) {
            self.insert_id(raw_id, None);
            return;
        }

        let id = self.with_attributes(attributes, |forwarder, metadata, values, parent| {
            let attributes = match parent.or(forwarder.parent.clone()) {
                Some(parent) => tracing::span::Attributes::child_of(parent, metadata, values),
                None => tracing::span::Attributes::new_root(metadata, values),
            };

            dispatcher.new_span(&attributes)
        });

        self.insert_id(raw_id, id);
    }

    fn record(
        &mut self,
        span: &<archive::SpanId as Archive>::Archived,
        values: &archive::ArchivedValueSet<'_, '_>,
        dispatcher: &tracing::Dispatch,
    ) {
        self.with_values(values, |forwarder, _, values| {
            forwarder.with_id(span, |span| {
                let record = tracing::span::Record::new(values);
                dispatcher.record(&span, &record);
            });
        });
    }

    fn record_follows_from(
        &mut self,
        span: &<archive::SpanId as Archive>::Archived,
        follows: &<archive::SpanId as Archive>::Archived,
        dispatcher: &tracing::Dispatch,
    ) {
        self.with_id(span, |span| {
            self.with_id(follows, |follows| {
                dispatcher.record_follows_from(&span, &follows)
            })
        });
    }

    fn event(
        &mut self,
        event: &archive::ArchivedAttributes<'_, '_>,
        dispatcher: &tracing::Dispatch,
    ) {
        if !self.is_enabled(&event.callsite_id, dispatcher) {
            return;
        }

        self.with_attributes(event, |forwarder, metadata, values, parent| {
            let parent = parent.or(forwarder.parent.clone());
            let event = tracing::Event::new_child_of(parent, metadata, values);
            dispatcher.event(&event);
        });
    }

    fn with_attributes<T>(
        &mut self,
        attributes: &archive::ArchivedAttributes<'_, '_>,
        f: impl FnOnce(
            &Self,
            &'static tracing::Metadata<'static>,
            &tracing::field::ValueSet<'_>,
            Option<span::Id>,
        ) -> T,
    ) -> Option<T> {
        self.with_values(&attributes.values, |forwarder, metadata, values| {
            let parent = match attributes
                .parent()
                .and_then(|id| forwarder.span_id_map.get(&id))
            {
                Some(Some(parent)) => Some(parent.clone()),
                Some(None) => return None,
                None => None,
            };

            Some(f(forwarder, metadata, values, parent))
        })
        .flatten()
    }

    fn with_values<T>(
        &mut self,
        values: &archive::ArchivedValueSet<'_, '_>,
        f: impl FnOnce(&Self, &'static tracing::Metadata<'static>, &tracing::field::ValueSet<'_>) -> T,
    ) -> Option<T> {
        let (metadata, _) = self.get_callsite(&values.callsite_id)?;

        let fields = metadata.fields();

        // Note (Dasaav): I was not initially sure it was stable, but drop order is guaranteed
        // to be reversed from the declaration order for these bump allocated vecs:
        // https://doc.rust-lang.org/reference/destructors.html#r-destructors.scope.intro
        let field_values = values.field_values(&self.bump);
        let mut values = bumpalo::vec![in &self.bump; None; fields.len()];

        for (index, value) in &field_values {
            if *index < values.len() {
                values[*index] = Some(value as &dyn tracing::Value);
            }
        }

        let values = fields.value_set_all(&values);

        Some(f(self, metadata, &values))
    }
}

static CALLSITES: RwLock<FxHashMap<callsite::Identifier, &'static archive::Metadata<'static>>> =
    RwLock::new(FxHashMap::with_hasher(FxBuildHasher));

impl BridgeToParent {
    pub fn init_subscriber(&self) {
        self.clone().init();
    }

    fn send_to_subscriber(&self, msg: SubscriberMsg<'_, '_>) {
        let _ = self.send(MsgToParent::Subscriber(msg));
    }

    fn get_callsite(
        &self,
        id: callsite::Identifier,
    ) -> Option<&'static archive::Metadata<'static>> {
        let callsites = match CALLSITES.read() {
            Ok(callsites) => callsites,
            Err(poisoned) => poisoned.into_inner(),
        };
        callsites.get(&id).cloned()
    }

    fn get_or_register_callsite(
        &self,
        metadata: &'static Metadata<'static>,
    ) -> &'static archive::Metadata<'static> {
        if let Some(metadata) = self.get_callsite(metadata.callsite()) {
            return metadata;
        }

        let mut callsites = match CALLSITES.write() {
            Ok(callsites) => callsites,
            Err(poisoned) => poisoned.into_inner(),
        };

        let field_names = Box::leak(archive::Metadata::field_names(metadata));
        let callsite_id = self.shared.callsite_id.fetch_add(1, Ordering::Relaxed);

        let id = metadata.callsite();
        let metadata = Box::new(archive::Metadata::from_tracing(
            metadata,
            field_names,
            callsite_id,
        ));

        self.send_to_subscriber(SubscriberMsg::RegisterCallsite(&metadata));

        callsites.entry(id).or_insert(Box::leak(metadata))
    }

    fn new_span_id(&self) -> span::Id {
        let raw_id = self.shared.span_id.fetch_add(1, Ordering::Relaxed);
        span::Id::from_u64(raw_id)
    }
}

impl CallsiteResolver for &BridgeToParent {
    fn register_callsite(
        &mut self,
        metadata: &'static tracing::Metadata<'static>,
    ) -> &'static archive::Metadata<'static> {
        self.get_or_register_callsite(metadata)
    }

    fn resolve_callsite(
        &mut self,
        id: tracing::callsite::Identifier,
    ) -> Option<&'static archive::Metadata<'static>> {
        self.get_callsite(id)
    }
}

impl Subscriber for BridgeToParent {
    fn register_callsite(&self, metadata: &'static Metadata<'static>) -> Interest {
        // Sends SubscriberMsg::RegisterCallsite if it's not already registered.
        self.get_or_register_callsite(metadata);

        if self.enabled(metadata) {
            Interest::always()
        } else {
            Interest::never()
        }
    }

    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        *metadata.level() <= max_level()
    }

    fn max_level_hint(&self) -> Option<LevelFilter> {
        Some(max_level())
    }

    fn new_span(&self, attributes: &span::Attributes<'_>) -> span::Id {
        bump(|bump| {
            let mut visitor = ValueSetVisitor::new(self, bump);

            let attributes = visitor.record_attributes(attributes);
            let span_id = self.new_span_id();

            self.send_to_subscriber(SubscriberMsg::NewSpan {
                span: span_id.into_non_zero_u64(),
                attributes,
            });

            span_id
        })
    }

    fn record(&self, span: &span::Id, values: &span::Record<'_>) {
        bump(|bump| {
            let mut visitor = ValueSetVisitor::new(self, bump);

            let values = visitor.record_fields(values, None);
            debug_assert_matches!(values, Some(_), "failed to record field values");

            if let Some(values) = values {
                self.send_to_subscriber(SubscriberMsg::Record {
                    span: span.into_non_zero_u64(),
                    values,
                });
            }
        });
    }

    fn record_follows_from(&self, span: &span::Id, follows: &span::Id) {
        self.send_to_subscriber(SubscriberMsg::RecordFollowsFrom {
            span: span.into_non_zero_u64(),
            follows: follows.into_non_zero_u64(),
        });
    }

    fn event_enabled(&self, event: &Event<'_>) -> bool {
        *event.metadata().level() <= max_level()
    }

    fn event(&self, event: &Event<'_>) {
        bump(|bump| {
            let mut visitor = ValueSetVisitor::new(self, bump);
            let event = visitor.record_event(event);
            self.send_to_subscriber(SubscriberMsg::Event(event));
        });
    }

    fn enter(&self, span: &span::Id) {
        self.send_to_subscriber(SubscriberMsg::Enter(span.into_non_zero_u64()));
    }

    fn exit(&self, span: &span::Id) {
        self.send_to_subscriber(SubscriberMsg::Exit(span.into_non_zero_u64()));
    }

    fn clone_span(&self, span: &span::Id) -> span::Id {
        let new_span = self.new_span_id();

        self.send_to_subscriber(SubscriberMsg::CloneSpan {
            old_span: span.into_non_zero_u64(),
            new_span: new_span.into_non_zero_u64(),
        });

        new_span
    }

    fn try_close(&self, span: span::Id) -> bool {
        self.send_to_subscriber(SubscriberMsg::TryClose(span.into_non_zero_u64()));
        false
    }
}

fn max_level() -> LevelFilter {
    fn level_filter(env_var: &str, default: LevelFilter) -> LevelFilter {
        env::var(env_var)
            .ok()
            .and_then(|env| env.parse().ok())
            .unwrap_or(default)
    }

    let console_level = level_filter("ME3_CONSOLE_LOG_LEVEL", LevelFilter::INFO);
    let file_level = level_filter("ME3_FILE_LOG_LEVEL", LevelFilter::DEBUG);

    console_level.max(file_level)
}

fn bump<T>(f: impl FnOnce(&bumpalo::Bump) -> T) -> T {
    thread_local! {
        static BUMP: RefCell<bumpalo::Bump> = RefCell::new(bumpalo::Bump::new());
    }

    BUMP.with(|bump| match bump.try_borrow_mut() {
        Ok(mut bump) => {
            let guard = DropGuard::new(&mut *bump, bumpalo::Bump::reset);
            f(*guard)
        }
        Err(_) => {
            // Fallback branch in case of a panic.
            hint::cold_path();
            let bump = bumpalo::Bump::new();
            f(&bump)
        }
    })
}
