use crate::handler::workspace::{
    list, create, update, get as get_handler, delete as delete_handler, members, remove_member, invite, cancel_invite,
    subscription, patch_member
};
use crate::state::AppState;
use axum::{
    Router,
    routing::{get, post, delete, patch},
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
        .route(
            "/{id}/invites/{invite}",
            delete(cancel_invite),
        )
        .route("/{id}/subscription", get(subscription))
}