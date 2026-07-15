use std::sync::Arc;

use tokio::{sync::Mutex, task};
use zbus::{Connection, fdo, interface, message::Header, object_server::SignalEmitter};

use crate::{auth, backend::NtpController, clock};

const SET_TIME: &str = "org.freedesktop.timedate1.set-time";
const SET_TIMEZONE: &str = "org.freedesktop.timedate1.set-timezone";
const SET_LOCAL_RTC: &str = "org.freedesktop.timedate1.set-local-rtc";
const SET_NTP: &str = "org.freedesktop.timedate1.set-ntp";

pub struct Timedated {
    controller: Option<Arc<NtpController>>,
    operation_lock: Mutex<()>,
}

impl Timedated {
    pub fn new(controller: Option<NtpController>) -> Self {
        Self {
            controller: controller.map(Arc::new),
            operation_lock: Mutex::new(()),
        }
    }

    fn controller(&self) -> fdo::Result<Arc<NtpController>> {
        self.controller
            .clone()
            .ok_or_else(|| fdo::Error::NotSupported("no supported NTP service found".into()))
    }
}

#[interface(name = "org.freedesktop.timedate1")]
impl Timedated {
    #[zbus(name = "SetTime")]
    async fn set_time(
        &self,
        usec_utc: i64,
        relative: bool,
        user_interaction: bool,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> fdo::Result<()> {
        auth::authorize(connection, &header, SET_TIME, user_interaction).await?;
        let _guard = self.operation_lock.lock().await;
        task::spawn_blocking(move || clock::set_time(usec_utc, relative))
            .await
            .map_err(|error| fdo::Error::Failed(error.to_string()))?
            .map_err(fdo::Error::Failed)
    }

    #[zbus(name = "SetTimezone")]
    async fn set_timezone(
        &self,
        timezone: String,
        user_interaction: bool,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        // Validate before opening an authentication prompt.
        let timezone_for_validation = timezone.clone();
        task::spawn_blocking(move || crate::clock::validate_timezone(&timezone_for_validation))
            .await
            .map_err(|error| fdo::Error::Failed(error.to_string()))?
            .map_err(fdo::Error::InvalidArgs)?;

        auth::authorize(connection, &header, SET_TIMEZONE, user_interaction).await?;
        let _guard = self.operation_lock.lock().await;
        task::spawn_blocking(move || clock::set_timezone(&timezone))
            .await
            .map_err(|error| fdo::Error::Failed(error.to_string()))?
            .map_err(fdo::Error::Failed)?;
        self.timezone_changed(&emitter).await?;
        Ok(())
    }

    #[zbus(name = "SetLocalRTC")]
    async fn set_local_rtc(
        &self,
        local_rtc: bool,
        fix_system: bool,
        user_interaction: bool,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        auth::authorize(connection, &header, SET_LOCAL_RTC, user_interaction).await?;
        let _guard = self.operation_lock.lock().await;
        task::spawn_blocking(move || clock::set_local_rtc(local_rtc, fix_system))
            .await
            .map_err(|error| fdo::Error::Failed(error.to_string()))?
            .map_err(fdo::Error::Failed)?;
        self.local_r_t_c_changed(&emitter).await?;
        Ok(())
    }

    #[zbus(name = "SetNTP")]
    async fn set_ntp(
        &self,
        use_ntp: bool,
        user_interaction: bool,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        auth::authorize(connection, &header, SET_NTP, user_interaction).await?;
        let _guard = self.operation_lock.lock().await;
        let controller = self.controller()?;
        task::spawn_blocking(move || controller.set_enabled(use_ntp))
            .await
            .map_err(|error| fdo::Error::Failed(error.to_string()))?
            .map_err(|error| fdo::Error::Failed(error.to_string()))?;
        self.n_t_p_changed(&emitter).await?;
        Ok(())
    }

    #[zbus(property, name = "Timezone")]
    fn timezone(&self) -> String {
        clock::timezone()
    }

    #[zbus(property, name = "LocalRTC")]
    fn local_rtc(&self) -> bool {
        clock::local_rtc()
    }

    #[zbus(property(emits_changed_signal = "false"), name = "CanNTP")]
    fn can_ntp(&self) -> bool {
        self.controller.is_some()
    }

    #[zbus(property, name = "NTP")]
    async fn ntp(&self) -> bool {
        let Some(controller) = self.controller.clone() else {
            return false;
        };
        task::spawn_blocking(move || controller.is_enabled().unwrap_or(false))
            .await
            .unwrap_or(false)
    }

    #[zbus(property(emits_changed_signal = "false"), name = "NTPSynchronized")]
    fn ntp_synchronized(&self) -> bool {
        clock::ntp_synchronized()
    }

    #[zbus(property(emits_changed_signal = "false"), name = "TimeUSec")]
    fn time_usec(&self) -> u64 {
        clock::time_usec()
    }

    #[zbus(property(emits_changed_signal = "false"), name = "RTCTimeUSec")]
    fn rtc_time_usec(&self) -> u64 {
        clock::rtc_time_usec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::{Proxy, connection, object_server::Interface};

    #[test]
    fn exposes_the_complete_timedate1_contract() {
        let service = Timedated::new(None);
        let mut xml = String::new();
        service.introspect_to_writer(&mut xml, 0);

        for method in ["SetTime", "SetTimezone", "SetLocalRTC", "SetNTP"] {
            assert!(xml.contains(&format!("<method name=\"{method}\">")));
        }
        for property in [
            "Timezone",
            "LocalRTC",
            "CanNTP",
            "NTP",
            "NTPSynchronized",
            "TimeUSec",
            "RTCTimeUSec",
        ] {
            assert!(xml.contains(&format!("<property name=\"{property}\"")));
        }
    }

    #[tokio::test]
    #[ignore = "requires a running session D-Bus"]
    async fn serves_properties_over_dbus() {
        let bus_name = format!("io.github.timedated_shim.Test{}", std::process::id());
        let connection = connection::Builder::session()
            .unwrap()
            .name(bus_name.as_str())
            .unwrap()
            .serve_at("/org/freedesktop/timedate1", Timedated::new(None))
            .unwrap()
            .build()
            .await
            .unwrap();
        let proxy = Proxy::new(
            &connection,
            bus_name.as_str(),
            "/org/freedesktop/timedate1",
            "org.freedesktop.timedate1",
        )
        .await
        .unwrap();

        assert!(!proxy.get_property::<bool>("CanNTP").await.unwrap());
        assert!(
            !proxy
                .get_property::<String>("Timezone")
                .await
                .unwrap()
                .is_empty()
        );
        assert!(proxy.get_property::<u64>("TimeUSec").await.unwrap() > 0);
    }
}
