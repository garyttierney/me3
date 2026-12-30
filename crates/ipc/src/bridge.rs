use std::{
    io, mem,
    panic::UnwindSafe,
    process::Command,
    sync::{Arc, LazyLock},
};

use me3_env::{deserialize_from_env, serialize_into_command};
use rkyv::{api::high::deserialize, rancor, Archive};

pub(crate) use crate::bridge::channel::SendError;
pub use crate::bridge::channel::{RecvError, RecvSpanGuard, SpanError};
use crate::{
    bridge::{
        channel::SendRecvError,
        mapping::{FileMapping, FileView},
        shared::SharedBridge,
        tracing::Tracing,
    },
    message::{MsgToChild, MsgToParent},
    request::{
        convert::{ConvertRequest, ConvertResponse},
        Request, RequestError, RequestId,
    },
};

mod atomic;
mod buffer;
mod channel;
mod mapping;
mod rel;
mod shared;
mod signal;
pub mod tracing;

/// An IPC bridge to the parent process.
///
/// Can be cheaply obtained any number of times with [`to_parent`], but must be preceded by
/// a single call to [`to_child`] in the parent process that creates it.
///
/// This end is [`Clone`] and dropping it does not close the connection.
#[derive(Clone)]
pub struct BridgeToParent {
    shared: &'static SharedBridge,
    tracing: Arc<Tracing>,
}

/// An IPC bridge to the child process.
///
/// Creating it with [`to_child`] allocates and sets up the connection.
///
/// Dropping this end closes the connection.
pub struct BridgeToChild {
    shared: &'static SharedBridge,
    _file_view: FileView,
    _file_mapping: FileMapping,
}

#[derive(Clone, Debug, thiserror::Error)]
pub enum BridgeError {
    #[error(transparent)]
    Os(Arc<io::Error>),

    #[error("JSON deserialization error: {0}")]
    Json(Box<str>),

    #[error("invalid bridge size (`size_mb` is {0})")]
    Size(u32),
}

#[derive(Clone)]
pub struct LogWriter<F: Fn(&str) -> MsgToParent<'_, '_> + Clone> {
    bridge: BridgeToParent,
    to_msg: F,
}

/// Opens the child end of the IPC bridge to the parent process.
///
/// Can be cheaply called any number of times, but must be preceded by
/// a single call to [`to_child`] in the parent process that creates it.
pub fn to_parent() -> Result<BridgeToParent, BridgeError> {
    static BRIDGE: LazyLock<Result<BridgeToParent, BridgeError>> = LazyLock::new(|| {
        let file_mapping = deserialize_from_env::<FileMapping>()
            .map_err(|e| BridgeError::Json(e.to_string().into_boxed_str()))?;
        let file_view = file_mapping.to_view()?;

        // SAFETY: the bridge was initialized by the parent process.
        let shared = unsafe { file_view.as_slice().cast::<SharedBridge>().as_ref() };

        // Forget both handles, they will be closed when the process finishes.
        mem::forget(file_view);
        mem::forget(file_mapping);

        Ok(BridgeToParent::new(shared))
    });
    BRIDGE.clone()
}

/// Creates the parent end of the IPC bridge to the child process.
///
/// This function allocates and sets up the connection a single time.
///
/// `size_mb` represents the size of the shared memory mapping between the processes (in MB).
/// This function accepts sizes between 1 MB and 1 GB.
#[must_use = "the connection is closed on drop"]
pub fn to_child(size_mb: u32, command: &mut Command) -> Result<BridgeToChild, BridgeError> {
    if size_mb == 0 || size_mb > 1024 {
        return Err(BridgeError::Size(size_mb));
    }

    let size = size_of::<SharedBridge>() + size_mb.next_power_of_two() as usize * 1024 * 1024;

    let file_mapping = FileMapping::open(size)?;
    let file_view = file_mapping.to_view()?;

    // SAFETY: `file_view` is a contiguous slice of shared memory.
    let shared =
        unsafe { SharedBridge::new_in(file_view.as_slice()).ok_or(BridgeError::Size(size_mb))? };

    serialize_into_command(&file_mapping, command);

    Ok(BridgeToChild {
        shared,
        _file_view: file_view,
        _file_mapping: file_mapping,
    })
}

impl BridgeToParent {
    fn new(shared: &'static SharedBridge) -> Self {
        Self {
            shared,
            tracing: Arc::default(),
        }
    }

    /// Returns a writer implementing [`io::Write`] for sending [`MsgToParent::ConsoleLog`]
    /// messages.
    ///
    /// The writer will error if it receives invalid UTF-8.
    #[inline]
    pub fn console_log_writer(
        &self,
    ) -> LogWriter<impl Fn(&str) -> MsgToParent<'_, '_> + Clone + 'static> {
        LogWriter {
            bridge: self.clone(),
            to_msg: |s| MsgToParent::ConsoleLog(s.as_bytes()),
        }
    }

    /// Returns a writer implementing [`io::Write`] for sending [`MsgToParent::FileLog`]
    /// messages.
    ///
    /// The writer will error if it receives invalid UTF-8.
    #[inline]
    pub fn file_log_writer(
        &self,
    ) -> LogWriter<impl Fn(&str) -> MsgToParent<'_, '_> + Clone + 'static> {
        LogWriter {
            bridge: self.clone(),
            to_msg: |s| MsgToParent::FileLog(s.as_bytes()),
        }
    }

    /// Fulfill a RPC request from the parent process with the appropriate function.
    ///
    /// Sends a [`MsgToParent::Response`] to the parent process.
    pub fn fulfill<Req, F>(
        &self,
        req: &<(RequestId, Request) as Archive>::Archived,
        f: F,
    ) -> Result<(), SendRecvError>
    where
        Req: ConvertRequest + UnwindSafe,
        F: FnOnce(Req) -> Req::Res + UnwindSafe,
    {
        let req = deserialize(req).map_err(|e| SendRecvError::Recv(RecvError::Deserialize(e)))?;
        self.fulfill_unarchived(req, f)?;
        Ok(())
    }

    /// Fulfill a RPC request from the parent process with the appropriate function.
    ///
    /// Sends a [`MsgToParent::Response`] to the parent process.
    pub fn fulfill_unarchived<Req, F>(
        &self,
        (id, req): (RequestId, Request),
        f: F,
    ) -> Result<(), SendError>
    where
        Req: ConvertRequest + UnwindSafe,
        F: FnOnce(Req) -> Req::Res + UnwindSafe,
    {
        let res = Request::fulfill(req, f).map(Req::Res::into_res);
        self.send(MsgToParent::Response((id, res)))?;
        Ok(())
    }

    /// Send a [`MsgToParent`] to the parent process.
    pub fn send(&self, msg: MsgToParent) -> Result<(), SendError> {
        self.shared.to_parent.send(msg)
    }

    /// Receive messages from the parent process.
    ///
    /// Only one thread can be in this span at a time.
    pub fn enter_recv_span(
        &self,
    ) -> Result<RecvSpanGuard<'_, MsgToChild, rancor::Error>, SpanError> {
        self.shared.to_child.enter_recv_span()
    }
}

impl BridgeToChild {
    /// Queue a RPC request in the child process and block until it completes, yielding the result.
    ///
    /// Sends a [`MsgToChild::Request`] to the child process.
    pub fn request<Req>(&self, req: Req) -> Result<Req::Res, RequestError>
    where
        Req: ConvertRequest,
    {
        if self.shared.to_parent.is_current_thread_recv() {
            // Prevent awaiting a request from the receive loop as it will block the thread.
            return Err(RequestError::RequestFromRecv);
        }

        let req = req.into_req();
        let id = Request::generate_id();
        req.await_response(id, |(id, req)| self.send(MsgToChild::Request((id, req))))
    }

    /// Send a [`MsgToChild`] to the parent process.
    pub fn send(&self, msg: MsgToChild) -> Result<(), SendError> {
        self.shared.to_child.send(msg)
    }

    /// Receive messages from the child process.
    ///
    /// Only one thread can be in this span at a time.
    pub fn enter_recv_span(
        &self,
    ) -> Result<RecvSpanGuard<'_, MsgToParent<'_, '_>, rancor::Error>, SpanError> {
        self.shared.to_parent.enter_recv_span()
    }
}

impl<F: Fn(&str) -> MsgToParent<'_, '_> + Clone> io::Write for LogWriter<F> {
    #[inline]
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let str = str::from_utf8(buf).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;

        self.bridge
            .send((self.to_msg)(str))
            .map_err(io::Error::other)?;

        Ok(str.len())
    }

    #[inline]
    fn flush(&mut self) -> io::Result<()> {
        // Could send `MsgToParent::Flush` here but `recv_loop` already does so automatically.
        Ok(())
    }
}

impl From<io::Error> for BridgeError {
    fn from(error: io::Error) -> Self {
        Self::Os(Arc::new(error))
    }
}

unsafe impl Send for BridgeToParent {}

unsafe impl Sync for BridgeToParent {}

unsafe impl Send for BridgeToChild {}

unsafe impl Sync for BridgeToChild {}
