//! The read key of `swarm serve`: a key of a second account, a viewer of the Flow company.

use super::{
    Board, Login, board_call, create_key, keychain_read, me, revoke_named, sign_in, step,
    store_checked,
};
use crate::{
    invalid,
    paperclip::{HttpStatus, READ_KEY, path_id},
};
use serde_json::{Value, json};
use std::{io, path::Path};

/// The read account's login. The account is a viewer of the Flow company: Paperclip lets it read
/// and refuses its writes, so the key in `READ_KEY` cannot change the board.
const READ_LOGIN: &str = "swarm-flow-read-login";
const READ_NAME: &str = "swarm-flow-read";
/// Paperclip's company role that may read and not write.
const VIEWER: &str = "viewer";

/// With the admin's key: make the read account a viewer of `company_id` only, then make, check
/// and store its new key in `READ_KEY` and revoke its earlier read keys. Each run makes a new read
/// key, so `--rotate` rotates it too.
pub(super) fn store_read_key(
    api_url: &str,
    company_id: &str,
    admin: &Board,
    keychain: Option<&Path>,
) -> io::Result<()> {
    let (board, account) = match stored_read_key(api_url, keychain)? {
        Some(stored) => stored,
        None => sign_in(api_url, READ_LOGIN, "swarm flow read", keychain)
            .map_err(|error| step("read account", error))?,
    };
    if !viewer_of(&account, company_id) {
        make_viewer(api_url, admin, &account, company_id)?;
    }

    let body = json!({"name": READ_NAME, "expiresAt": null});
    let (key, key_id) = create_key(api_url, &board, &body)?;
    let read = Board::Key(key.clone());
    let checked = me(api_url, &read).map_err(|error| step("read key check", error))?;
    let own_key = checked["source"] == "board_key" && checked["keyId"] == key_id;
    if !(own_key && viewer_of(&checked, company_id)) {
        return Err(invalid(
            "read key check: the key is not a key of a viewer of company_id",
        ));
    }

    store_checked(READ_KEY, &key, keychain).map_err(|error| step("Keychain", error))?;
    revoke_named(api_url, &read, READ_NAME, &key_id).map_err(|error| {
        step(
            "revoke old read keys (the new read key is stored; run again)",
            error,
        )
    })
}

/// The stored read key and who it is, while Paperclip takes it and it is a key of the account of
/// `READ_LOGIN`. It spares a sign-in: Paperclip allows 3 sign-ins in 10 s, and the admin's run
/// signs in too.
fn stored_read_key(api_url: &str, keychain: Option<&Path>) -> io::Result<Option<(Board, Value)>> {
    let (Some(key), Some(login)) = (
        keychain_read(READ_KEY, keychain)?,
        keychain_read(READ_LOGIN, keychain)?,
    ) else {
        return Ok(None);
    };
    let login = Login::parse(READ_LOGIN, &login)?;

    let board = Board::Key(key);
    match me(api_url, &board) {
        Ok(account) if account["user"]["email"] == login.email.as_str() => {
            Ok(Some((board, account)))
        }
        Ok(_) => Ok(None),
        Err(error) if HttpStatus::of(&error) == Some(401) => Ok(None),
        Err(error) => Err(step("read key", error)),
    }
}

/// Not an instance admin, and an active viewer of `company_id`: it reads the company and cannot
/// write.
fn viewer_of(me: &Value, company_id: &str) -> bool {
    me["isInstanceAdmin"] == false
        && me["memberships"].as_array().is_some_and(|memberships| {
            memberships.iter().any(|membership| {
                membership["companyId"] == company_id
                    && membership["membershipRole"] == VIEWER
                    && membership["status"] == "active"
            })
        })
}

/// Give the account access to `company_id` only, then set its role there to viewer.
fn make_viewer(api_url: &str, admin: &Board, me: &Value, company_id: &str) -> io::Result<()> {
    if me["isInstanceAdmin"] != false {
        return Err(invalid(
            "the read account is an instance admin, so its key could write; remove its instance admin role in Paperclip and run again",
        ));
    }
    let user = path_id(me["userId"].as_str().unwrap_or_default())?;
    let company = path_id(company_id)?;
    let viewer = |error| step("make the read account a viewer of company_id", error);

    let access = format!("/api/admin/users/{user}/company-access");
    let companies = json!({"companyIds": [company_id]});
    board_call(api_url, admin, "PUT", &access, Some(&companies)).map_err(viewer)?;

    let members = format!("/api/companies/{company}/members");
    let members = board_call(api_url, admin, "GET", &members, None).map_err(viewer)?;
    let member = members["members"]
        .as_array()
        .and_then(|members| members.iter().find(|member| member["principalId"] == user))
        .and_then(|member| member["id"].as_str())
        .ok_or_else(|| invalid("Paperclip lists no membership of the read account"))?;

    let role = format!("/api/companies/{company}/members/{}", path_id(member)?);
    let body = json!({"membershipRole": VIEWER});
    board_call(api_url, admin, "PATCH", &role, Some(&body)).map_err(viewer)?;
    Ok(())
}
