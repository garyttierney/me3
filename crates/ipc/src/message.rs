use rkyv::{with::InlineAsBox, Archive, Serialize};

use crate::{
    bridge::tracing::SubscriberMsg,
    request::{Request, RequestError, RequestId, Response},
};

/// Messages that can be received by
/// [`BridgeToChild::recv_loop`](crate::bridge::BridgeToChild::recv_loop).
#[derive(Clone, Archive, Serialize)]
pub enum MsgToParent<'a, 'b> {
    /// A single log message from the child process meant for the console.
    ConsoleLog(#[rkyv(with = InlineAsBox)] &'a [u8]),

    /// A single log message from the child process meant for the log file.
    FileLog(#[rkyv(with = InlineAsBox)] &'a [u8]),

    /// RPC response coming from the child process.
    ///
    /// The message thread must use [`Response::forward`](crate::request::Response::forward) to
    /// unblock the thread waiting on the response.
    Response((RequestId, Result<Response, RequestError>)),

    /// Tracing subscriber message from the child process.
    Subscriber(SubscriberMsg<'a, 'b>),
}

/// Messages that can be received by
/// [`BridgeToParent::recv_loop`](crate::bridge::BridgeToParent::recv_loop).
#[derive(Clone, Archive, Serialize)]
pub enum MsgToChild {
    /// RPC request coming from the parent process.
    ///
    /// See [`BridgeToParent::fulfill`](crate::bridge::BridgeToParent::fulfill).
    Request((RequestId, Request)),

    /// The child process must exit.
    Exit,
}
