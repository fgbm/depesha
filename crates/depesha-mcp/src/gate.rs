use std::convert::Infallible;

use bytes::Bytes;
use http::{HeaderValue, Request, Response, StatusCode, header};
use http_body_util::{BodyExt, Full, combinators::BoxBody};
use hyper::body::Incoming;

use crate::{
    access::{Grant, hash},
    host::Host,
    server::Mcp,
};

pub type Body = BoxBody<Bytes, Infallible>;

fn plain(code: StatusCode) -> Response<Body> {
    let mut response = Response::new(Full::new(Bytes::new()).boxed());
    *response.status_mut() = code;
    if code == StatusCode::UNAUTHORIZED {
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    }
    response
}

fn bearer(request: &Request<Incoming>) -> Option<&str> {
    let value = request.headers().get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| token.trim())
}

/// Checks a request before the protocol layer sees it; the host check comes from that layer.
pub async fn guard(request: Request<Incoming>, host: &dyn Host, mcp: &Mcp) -> Response<Body> {
    let mut request = request;
    if request.uri().path() != "/mcp" {
        return plain(StatusCode::NOT_FOUND);
    }
    if request.headers().contains_key(header::ORIGIN) {
        return plain(StatusCode::FORBIDDEN);
    }
    let Some(token) = bearer(&request) else {
        return plain(StatusCode::UNAUTHORIZED);
    };
    let hashed = hash(token);
    let Some(client) = host.clients().into_iter().find(|c| c.token_hash == hashed) else {
        return plain(StatusCode::UNAUTHORIZED);
    };
    request.extensions_mut().insert(Grant::of(&client));
    mcp.handle(request).await
}
