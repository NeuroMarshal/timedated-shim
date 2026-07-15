use std::collections::HashMap;

use zbus::{
    Connection, fdo,
    message::Header,
    zvariant::{OwnedValue, Str},
};

const POLKIT_BUS: &str = "org.freedesktop.PolicyKit1";
const POLKIT_PATH: &str = "/org/freedesktop/PolicyKit1/Authority";
const POLKIT_INTERFACE: &str = "org.freedesktop.PolicyKit1.Authority";
const ALLOW_USER_INTERACTION: u32 = 1;

pub async fn authorize(
    connection: &Connection,
    header: &Header<'_>,
    action: &str,
    interactive: bool,
) -> fdo::Result<()> {
    let sender = header
        .sender()
        .ok_or_else(|| fdo::Error::AccessDenied("D-Bus caller has no unique name".into()))?;

    let mut subject_details = HashMap::<String, OwnedValue>::new();
    subject_details.insert("name".into(), OwnedValue::from(Str::from(sender.as_str())));
    let subject = ("system-bus-name", subject_details);
    let details = HashMap::<String, String>::new();
    let flags = if interactive {
        ALLOW_USER_INTERACTION
    } else {
        0
    };

    let reply = connection
        .call_method(
            Some(POLKIT_BUS),
            POLKIT_PATH,
            Some(POLKIT_INTERFACE),
            "CheckAuthorization",
            &(subject, action, details, flags, ""),
        )
        .await
        .map_err(|error| fdo::Error::Failed(format!("polkit request failed: {error}")))?;

    let (authorized, _challenge, _details): (bool, bool, HashMap<String, String>) = reply
        .body()
        .deserialize()
        .map_err(|error| fdo::Error::Failed(format!("invalid polkit response: {error}")))?;

    if authorized {
        Ok(())
    } else {
        Err(fdo::Error::AccessDenied(format!(
            "not authorized for {action}"
        )))
    }
}
