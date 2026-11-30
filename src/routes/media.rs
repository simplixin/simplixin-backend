use crate::state::AppState;
use crate::handler::crud;
use crate::handler::media;

use axum::{
    Router,
    extract::Extension,
    routing::get,
};

pub fn media_routes() -> Router<AppState> {
    Router::new()
        .route("/", get(crud::list).post(crud::create))
        .route(
            "/{id}",
            get(crud::get_one)
                .patch(crud::update)
                .delete(media::delete_asset),
        )
        .layer(Extension(crud::TableConfig::scoped("media_assets")))
}