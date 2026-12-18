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

#[derive(Debug, thiserror::Error, ApiError)]
enum Clashes {
    #[error("missing")]
    Missing,
    #[error("gone")]
    #[api(code = "missing")]
    Gone,
    #[error("taken")]
    Taken,
    #[error("used")]
    #[api(code = "taken")]
    Used,
}

// The derive's errors are the only ones, since the enum still has the impls.
fn code(error: &AppError) -> &'static str {
    let _ = <AppError as utoipa::PartialSchema>::schema();
    error.error_code()
}

fn main() {}
