use crate::handler::workspace::{
    cancel_invite, create, delete as delete_handler, get as get_handler, invite, list, members,
    patch_member, remove_member, subscription, update,
};
use crate::state::AppState;
use axum::{
    Router,
    routing::{delete, get, patch, post},
};

pub fn workspace_routes() -> Router<AppState> {
    Router::new()
        .route("/", get(list).post(create))
        .route(
            "/{id}",
            get(get_handler).patch(update).delete(delete_handler),
        )
        .route("/{id}/members", get(members))
        .route(
            "/{id}/members/{user}",
            patch(patch_member).delete(remove_member),
        )
        .route("/{id}/invites", post(invite))
        .route("/{id}/invites/{invite}", delete(cancel_invite))
        .route("/{id}/subscription", get(subscription))
}
