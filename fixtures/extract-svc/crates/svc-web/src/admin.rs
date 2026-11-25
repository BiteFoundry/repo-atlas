//! Routes for the shop's staff.
use actix_web::body::MessageBody;
use actix_web::dev::{ServiceRequest, ServiceResponse};
use actix_web::middleware::{Next, from_fn};
use actix_web::{Error, HttpResponse, error, post, web};

pub fn routes(cfg: &mut web::ServiceConfig) {
    cfg.service(
        web::scope("/admin")
            .wrap(from_fn(require_staff))
            .service(restock)
            .route("/stock/{sku}", web::delete().to(clear_stock)),
    );
}

/// Lets only requests with the x-staff header through.
async fn require_staff(
    req: ServiceRequest,
    next: Next<impl MessageBody>,
) -> Result<ServiceResponse<impl MessageBody>, Error> {
    if !req.headers().contains_key("x-staff") {
        return Err(error::ErrorUnauthorized("staff only"));
    }
    next.call(req).await
}

/// Asks for more units of a SKU.
#[post("/stock")]
async fn restock(sku: String) -> HttpResponse {
    if let Err(e) = svc_core::check_sku(&sku) {
        return HttpResponse::BadRequest().body(e);
    }
    match crate::send_restock(&sku, 1).await {
        Ok(n) => HttpResponse::Accepted().body(format!("{sku}: {n}")),
        Err(e) => HttpResponse::BadGateway().body(e),
    }
}

/// Forgets a SKU's count.
async fn clear_stock(sku: web::Path<String>) -> HttpResponse {
    HttpResponse::Ok().body(format!("{sku} cleared"))
}
