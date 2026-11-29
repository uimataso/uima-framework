use uima_http_api::ApiError;

#[derive(Debug, thiserror::Error, ApiError)]
enum AppError {
    #[error("ok")]
    #[api(status = 200)]
    Ok,
    #[error("bad")]
    #[api(code = "Bad")]
    Bad,
}

// The derive's errors are the only ones: the enum still has the impls.
fn code(error: &AppError) -> &'static str {
    let _ = <AppError as utoipa::PartialSchema>::schema();
    error.error_code()
}

fn main() {}
