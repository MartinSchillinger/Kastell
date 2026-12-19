//! Lets GPUI load the remote images of HTML emails.
//!
//! GPUI fetches an image URL through the app's HTTP client, and without one
//! every image fails. This client hands the request to the core's
//! [`ImageFetcher`] on the Tokio runtime. Only the reader asks for remote
//! images, and only once the user allowed them: blocked images never reach
//! the renderer with their URL.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use gpui_kit::http_client::http::HeaderValue;
use gpui_kit::http_client::{AsyncBody, HttpClient, Method, Request, Response, Url};
use kastell_core::html::images::ImageFetcher;

pub struct RemoteImages {
    fetcher: ImageFetcher,
    runtime: tokio::runtime::Handle,
}

impl RemoteImages {
    pub fn new(runtime: tokio::runtime::Handle) -> kastell_core::Result<Self> {
        Ok(Self { fetcher: ImageFetcher::new()?, runtime })
    }
}

type Reply = Pin<Box<dyn Future<Output = anyhow::Result<Response<AsyncBody>>> + Send>>;

impl HttpClient for RemoteImages {
    fn user_agent(&self) -> Option<&HeaderValue> {
        None
    }

    fn proxy(&self) -> Option<&Url> {
        None
    }

    fn send(&self, request: Request<AsyncBody>) -> Reply {
        if request.method() != Method::GET {
            return Box::pin(async { Err(anyhow::anyhow!("only images are loaded")) });
        }
        let url = request.uri().to_string();
        let fetcher = self.fetcher.clone();
        let task = self.runtime.spawn(async move { fetcher.fetch(&url).await });
        Box::pin(async move {
            let image = task.await??;
            Ok(Response::builder().status(image.status).body(AsyncBody::from(image.bytes))?)
        })
    }
}

/// Installs the client for the whole app.
pub fn install(state: &crate::state::AppState, cx: &mut gpui_kit::App) {
    match RemoteImages::new(state.runtime()) {
        Ok(client) => cx.set_http_client(Arc::new(client)),
        Err(error) => tracing::warn!(%error, "remote images cannot load"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::http_client::AsyncBody;
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn loads_images_from_gpui() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let server = runtime.block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .respond_with(ResponseTemplate::new(200).set_body_bytes(b"GIF89a".to_vec()))
                .mount(&server)
                .await;
            server
        });
        let client = RemoteImages::new(runtime.handle().clone()).unwrap();
        let request = Request::get(format!("{}/p.gif", server.uri())).body(AsyncBody::empty()).unwrap();
        // GPUI's executor is not Tokio: poll the reply from a plain thread.
        let response = std::thread::spawn(move || pollster(client.send(request))).join().unwrap().unwrap();
        assert_eq!(response.status(), 200);

        let client = RemoteImages::new(runtime.handle().clone()).unwrap();
        let post = Request::post(server.uri()).body(AsyncBody::empty()).unwrap();
        assert!(std::thread::spawn(move || pollster(client.send(post))).join().unwrap().is_err());
    }

    fn pollster<T>(future: impl Future<Output = T>) -> T {
        let mut future = std::pin::pin!(future);
        let thread = std::thread::current();
        let waker = std::task::Waker::from(Arc::new(Unpark(thread)));
        let mut context = std::task::Context::from_waker(&waker);
        loop {
            if let std::task::Poll::Ready(value) = future.as_mut().poll(&mut context) {
                return value;
            }
            std::thread::park();
        }
    }

    struct Unpark(std::thread::Thread);

    impl std::task::Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
}
