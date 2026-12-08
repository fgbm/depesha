use std::{
    io,
    net::{Ipv4Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::never::NeverSessionManager,
};
use tokio::{
    net::TcpListener,
    sync::Semaphore,
    task::{JoinHandle, JoinSet},
};
use tokio_util::sync::CancellationToken;

use crate::{gate, host::Host, tools::Tools};

pub type Mcp = StreamableHttpService<Tools, NeverSessionManager>;

const MAX_CONNECTIONS: usize = 32;
const MAX_BODY: usize = 1 << 20;
const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(10);
const ACCEPT_PAUSE: Duration = Duration::from_millis(200);

/// A running listener on 127.0.0.1; dropping it stops the listener.
pub struct Server {
    addr: SocketAddr,
    stop: CancellationToken,
    task: Option<JoinHandle<()>>,
}

impl Server {
    pub async fn start(host: Arc<impl Host>, port: u16) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
        let addr = listener.local_addr()?;
        let stop = CancellationToken::new();
        let host: Arc<dyn Host> = host;
        let config = StreamableHttpServerConfig::default()
            .with_legacy_session_mode(false)
            .with_json_response(true)
            .enforce_origin_validation()
            .with_max_request_body_bytes(MAX_BODY)
            .with_cancellation_token(stop.child_token());
        let mcp = StreamableHttpService::new(
            {
                let host = host.clone();
                move || Ok(Tools::new(host.clone()))
            },
            Arc::new(NeverSessionManager::default()),
            config,
        );
        let task = tokio::spawn(serve(listener, host, mcp, stop.clone()));
        Ok(Self {
            addr,
            stop,
            task: Some(task),
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Returns when the port is free: connections are closed and running calls are cancelled.
    pub async fn stop(mut self) {
        self.stop.cancel();
        if let Some(task) = self.task.take() {
            task.await.ok();
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.cancel();
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

async fn serve(listener: TcpListener, host: Arc<dyn Host>, mcp: Mcp, stop: CancellationToken) {
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let mut connections = JoinSet::new();
    loop {
        let permit = tokio::select! {
            () = stop.cancelled() => break,
            Ok(permit) = slots.clone().acquire_owned() => permit,
        };
        let stream = tokio::select! {
            () = stop.cancelled() => break,
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => stream,
                Err(error) => {
                    tracing::warn!(%error, "mcp: accept failed");
                    tokio::time::sleep(ACCEPT_PAUSE).await;
                    continue;
                }
            },
        };
        while connections.try_join_next().is_some() {}
        let (host, mcp) = (host.clone(), mcp.clone());
        connections.spawn(async move {
            let service = service_fn(move |request| {
                let (host, mcp) = (host.clone(), mcp.clone());
                async move { Ok::<_, std::convert::Infallible>(gate::guard(request, host.as_ref(), &mcp).await) }
            });
            let served = hyper::server::conn::http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(HEADER_READ_TIMEOUT)
                .serve_connection(TokioIo::new(stream), service)
                .await;
            if let Err(error) = served {
                tracing::debug!(%error, "mcp: connection ended");
            }
            drop(permit);
        });
    }
    drop(listener);
    connections.shutdown().await;
}
