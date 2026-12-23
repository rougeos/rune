//! Re-entrant D-Bus [`ObjectServer`], [`Interface`] trait, built-in standard interfaces
//! (`Properties`, `Introspectable`, `Peer`), and [`dbus_properties!`] helper macro.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::connection::Connection;
use crate::decode::{DbusDecode, Decoder};
use crate::encode::EncodedBody;
use crate::error::MethodError;
use crate::message::{Header, Message, MessageFlags};
use crate::names::{validate_interface_name, validate_object_path};
use crate::value::{Value, VarDict};

const PEER_IFACE: &str = "org.freedesktop.DBus.Peer";
const INTROSPECTABLE_IFACE: &str = "org.freedesktop.DBus.Introspectable";
const PROPERTIES_IFACE: &str = "org.freedesktop.DBus.Properties";

/// Stack buffer for appending a trailing `'/'` when querying `BTreeMap::range` on non-root paths.
const CHILD_PREFIX_STACK_LEN: usize = 256;

/// Context passed to [`Interface::call`] handlers.
pub struct CallContext<'a> {
    pub conn: &'a Connection,
    pub header: &'a Header,
    pub path: &'a str,
    is_deferred: &'a AtomicBool,
}

impl<'a> CallContext<'a> {
    /// Returns the D-Bus unique sender name of the caller, when present.
    pub fn sender(&self) -> Option<&'a str> {
        self.header.sender.as_deref()
    }

    /// Takes this call's reply out of the dispatcher's hands, so that the handler can return at
    /// once and answer later, from any thread, with [`Reply::send`]. What the handler then
    /// returns is not sent, and neither is an error the dispatcher would have added after it
    /// (unconsumed arguments): a handler that defers has read its arguments first. A [`Reply`]
    /// dropped unsent answers `org.freedesktop.DBus.Error.Failed`, so a caller is never left
    /// waiting for its own timeout. Returns `None` when this call was already deferred.
    pub fn defer(&self) -> Option<Reply> {
        if self.is_deferred.swap(true, Ordering::Relaxed) {
            return None;
        }
        Some(Reply {
            conn: Some(self.conn.clone()),
            reply_serial: self.header.serial,
            destination: self.header.sender.clone(),
            is_expected: !self.header.flags.contains(MessageFlags::NO_REPLY_EXPECTED),
        })
    }
}

/// The reply to a method call whose handler deferred it with [`CallContext::defer`].
///
/// It is `Send`: a handler may hand it to a worker thread. Exactly one answer is sent for the
/// call: the one given to [`Self::send`], or, when it is dropped unsent, an
/// `org.freedesktop.DBus.Error.Failed`. When the caller asked for no reply, nothing is sent.
#[must_use = "a Reply dropped unsent answers org.freedesktop.DBus.Error.Failed"]
pub struct Reply {
    conn: Option<Connection>,
    reply_serial: u32,
    destination: Option<String>,
    is_expected: bool,
}

impl Reply {
    /// The D-Bus unique sender name of the caller this reply goes to, when present.
    pub fn sender(&self) -> Option<&str> {
        self.destination.as_deref()
    }

    /// Sends the method's answer: its return value, or an error. An error of the connection
    /// itself (closed, or a write past its deadline) is returned; the reply is spent either way.
    pub fn send(mut self, result: core::result::Result<EncodedBody, MethodError>) -> crate::Result<()> {
        match self.conn.take() {
            Some(conn) => self.answer(&conn, result),
            None => Ok(()),
        }
    }

    fn answer(
        &self,
        conn: &Connection,
        result: core::result::Result<EncodedBody, MethodError>,
    ) -> crate::Result<()> {
        if !self.is_expected {
            return Ok(());
        }
        let reply = reply_message(conn, self.reply_serial, self.destination.as_deref(), result)?;
        conn.send_message(&reply)
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            let err = MethodError::failed("the method's reply was dropped unsent");
            drop(self.answer(&conn, Err(err)));
        }
    }
}

fn reply_message(
    conn: &Connection,
    reply_serial: u32,
    destination: Option<&str>,
    result: core::result::Result<EncodedBody, MethodError>,
) -> crate::Result<Message> {
    let serial = conn.next_serial();
    match result {
        Ok(body) => Ok(Message::method_return_encoded(serial, reply_serial, destination, body)),
        Err(err) => Message::error_reply(serial, reply_serial, destination, &err.name, &err.message),
    }
}

/// D-Bus object interface served by [`ObjectServer`].
///
/// Handlers take `&self` so [`ObjectServer`] clones the `Arc<dyn Interface>` and drops its
/// registry lock before invoking any method or property callback—preventing deadlocks during
/// re-entrant calls (such as AT-SPI2 `Socket.Embed` -> `Properties.Set("Id")`).
pub trait Interface: Send + Sync + 'static {
    fn name(&self) -> &'static str;

    fn call(
        &self,
        ctx: &CallContext<'_>,
        member: &str,
        args: &mut Decoder<'_>,
    ) -> core::result::Result<EncodedBody, MethodError>;

    fn get_property(&self, _name: &str) -> Option<core::result::Result<Value, MethodError>> {
        None
    }

    fn set_property(
        &self,
        _name: &str,
        _value: Value,
    ) -> Option<core::result::Result<(), MethodError>> {
        None
    }

    /// Populates `out` for `org.freedesktop.DBus.Properties.GetAll`. Properties whose getter
    /// returns `Err(_)` are omitted rather than failing `GetAll`.
    fn get_all_properties(&self, _out: &mut VarDict) {}

    /// Optional expected D-Bus input signature for `member`. When `Some(sig)` is returned,
    /// [`ObjectServer`] rejects mismatched wire signatures with `InvalidArgs` before calling
    /// [`Self::call`].
    fn expected_method_signature(&self, _member: &str) -> Option<&'static str> {
        None
    }

    /// Appends `<method>` and `<signal>` XML elements inside `<interface>`.
    fn introspect_methods(&self, _out: &mut String) {}

    /// Appends `<property>` XML elements inside `<interface>` (implemented by
    /// [`crate::dbus_properties!`]).
    fn introspect_properties(&self, _out: &mut String) {}

    /// Appends all XML elements (`<method>`, `<property>`, `<signal>`) inside `<interface>`.
    fn introspect_xml(&self, out: &mut String) {
        self.introspect_methods(out);
        self.introspect_properties(out);
    }
}

/// Declarative helper macro that implements [`Interface::get_property`],
/// [`Interface::set_property`], [`Interface::get_all_properties`], and
/// [`Interface::introspect_properties`] (automatically marking writable properties
/// `access="readwrite"`) from a single property table.
#[macro_export]
macro_rules! dbus_properties {
    (
        $self:ident,
        get: { $( $rname:literal : $rsig:literal => $rbody:expr ),* $(,)? }
        $(, set: { $( $wname:literal : $wpat:pat => $wbody:expr ),* $(,)? } )?
    ) => {
        fn get_property(
            &$self,
            name: &str,
        ) -> Option<core::result::Result<$crate::Value, $crate::MethodError>> {
            match name {
                $( $rname => Some(($rbody).map($crate::Value::from)), )*
                _ => None,
            }
        }

        $(
            fn set_property(
                &$self,
                name: &str,
                value: $crate::Value,
            ) -> Option<core::result::Result<(), $crate::MethodError>> {
                match name {
                    $(
                        $wname => {
                            let val = value.into_unwrapped();
                            Some(match val {
                                $wpat => $wbody,
                                _ => Err($crate::MethodError::invalid_args(concat!(
                                    "invalid type for property ",
                                    $wname
                                ))),
                            })
                        }
                    )*
                    _ => None,
                }
            }
        )?

        fn get_all_properties(&$self, out: &mut $crate::VarDict) {
            $(
                if let Ok(val) = $rbody {
                    out.insert($rname.to_owned(), $crate::Value::from(val));
                }
            )*
        }

        fn introspect_properties(&$self, out: &mut String) {
            const WRITABLE: &[&str] = &[ $( $( $wname, )* )? ];
            $(
                let access = if WRITABLE.contains(&$rname) { "readwrite" } else { "read" };
                out.push_str(concat!(
                    r#"    <property name=""#,
                    $rname,
                    r#"" type=""#,
                    $rsig,
                    r#"" access=""#,
                ));
                out.push_str(access);
                out.push_str(r#""/>"#);
                out.push('\n');
            )*
        }
    };
}

/// Registry of served D-Bus object paths and their interfaces.
#[derive(Default)]
pub struct ObjectServer {
    objects: BTreeMap<String, BTreeMap<&'static str, Arc<dyn Interface>>>,
}

impl ObjectServer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers `iface` at `path`. Returns `true` if newly inserted, `false` if replacing an
    /// existing registration for the same `(path, iface.name())` or if `path` / `iface.name()` is
    /// not a valid D-Bus object path or interface name.
    pub fn serve_at<I: Interface>(&mut self, path: &str, iface: I) -> bool {
        let name = iface.name();
        if validate_object_path(path).is_err() || validate_interface_name(name).is_err() {
            return false;
        }
        let entry = self.objects.entry(path.to_owned()).or_default();
        entry.insert(name, Arc::new(iface)).is_none()
    }

    /// Removes interface `interface_name` from `path`. Returns `true` if it was present.
    pub fn remove_interface(&mut self, path: &str, interface_name: &str) -> bool {
        let Some(ifaces) = self.objects.get_mut(path) else {
            return false;
        };
        let removed = ifaces.remove(interface_name).is_some();
        if ifaces.is_empty() {
            self.objects.remove(path);
        }
        removed
    }

    fn get_interface(&self, path: &str, iface_name: &str) -> Option<Arc<dyn Interface>> {
        self.objects.get(path)?.get(iface_name).cloned()
    }

    fn has_object(&self, path: &str) -> bool {
        self.objects.contains_key(path)
    }

    fn all_interfaces(&self, path: &str) -> Vec<Arc<dyn Interface>> {
        self.objects
            .get(path)
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default()
    }

    fn child_nodes(&self, path: &str) -> BTreeSet<String> {
        collect_child_nodes(&self.objects, path)
    }

    fn introspect(&self, path: &str) -> core::result::Result<String, MethodError> {
        let children = self.child_nodes(path);
        let ifaces = self.objects.get(path);
        if ifaces.is_none() && children.is_empty() && path != "/" {
            return Err(MethodError::unknown_object(format!("No object at {path}")));
        }
        let mut xml = String::from(
            "<!DOCTYPE node PUBLIC \"-//freedesktop//DTD D-BUS Object Introspection 1.0//EN\"\n\
             \"http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd\">\n<node>\n",
        );
        xml.push_str(
            "  <interface name=\"org.freedesktop.DBus.Peer\">\n\
             \x20   <method name=\"Ping\"/>\n\
             \x20   <method name=\"GetMachineId\"><arg name=\"machine_uuid\" type=\"s\" direction=\"out\"/></method>\n\
             \x20 </interface>\n\
             \x20 <interface name=\"org.freedesktop.DBus.Introspectable\">\n\
             \x20   <method name=\"Introspect\"><arg name=\"xml_data\" type=\"s\" direction=\"out\"/></method>\n\
             \x20 </interface>\n\
             \x20 <interface name=\"org.freedesktop.DBus.Properties\">\n\
             \x20   <method name=\"Get\"><arg name=\"interface_name\" type=\"s\" direction=\"in\"/><arg name=\"property_name\" type=\"s\" direction=\"in\"/><arg name=\"value\" type=\"v\" direction=\"out\"/></method>\n\
             \x20   <method name=\"Set\"><arg name=\"interface_name\" type=\"s\" direction=\"in\"/><arg name=\"property_name\" type=\"s\" direction=\"in\"/><arg name=\"value\" type=\"v\" direction=\"in\"/></method>\n\
             \x20   <method name=\"GetAll\"><arg name=\"interface_name\" type=\"s\" direction=\"in\"/><arg name=\"props\" type=\"a{sv}\" direction=\"out\"/></method>\n\
             \x20   <signal name=\"PropertiesChanged\"><arg name=\"interface_name\" type=\"s\"/><arg name=\"changed_properties\" type=\"a{sv}\"/><arg name=\"invalidated_properties\" type=\"as\"/></signal>\n\
             \x20 </interface>\n",
        );
        if let Some(map) = ifaces {
            for (name, iface) in map {
                xml.push_str("  <interface name=\"");
                push_xml_escaped(&mut xml, name);
                xml.push_str("\">\n");
                iface.introspect_xml(&mut xml);
                xml.push_str("  </interface>\n");
            }
        }
        for child in children {
            xml.push_str("  <node name=\"");
            push_xml_escaped(&mut xml, &child);
            xml.push_str("\"/>\n");
        }
        xml.push_str("</node>\n");
        Ok(xml)
    }
}

fn push_xml_escaped(out: &mut String, s: &str) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
}

/// Collects immediate child path segments strictly below `path` using a bounded `BTreeMap::range`
/// seek instead of scanning the full object registry.
pub(crate) fn collect_child_nodes<V>(
    objects: &BTreeMap<String, V>,
    path: &str,
) -> BTreeSet<String> {
    if path == "/" {
        return collect_child_nodes_under(objects, "/");
    }
    let len = path.len();
    if len < CHILD_PREFIX_STACK_LEN {
        let mut buf = [0u8; CHILD_PREFIX_STACK_LEN];
        buf[..len].copy_from_slice(path.as_bytes());
        buf[len] = b'/';
        if let Ok(prefix) = core::str::from_utf8(&buf[..=len]) {
            return collect_child_nodes_under(objects, prefix);
        }
    }
    let mut owned = String::with_capacity(len + 1);
    owned.push_str(path);
    owned.push('/');
    collect_child_nodes_under(objects, &owned)
}

fn collect_child_nodes_under<V>(objects: &BTreeMap<String, V>, prefix: &str) -> BTreeSet<String> {
    let mut children = BTreeSet::new();
    for (key, _) in objects.range::<str, _>((Bound::Excluded(prefix), Bound::Unbounded)) {
        let Some(rest) = key.strip_prefix(prefix) else {
            break;
        };
        let first = rest.split_once('/').map_or(rest, |(head, _)| head);
        if !first.is_empty() && !children.contains(first) {
            children.insert(first.to_owned());
        }
    }
    children
}

/// Dispatches an incoming `METHOD_CALL` against `server`, sending its `METHOD_RETURN` or `ERROR`
/// reply on `conn` unless `NO_REPLY_EXPECTED` is set or the handler deferred it
/// ([`CallContext::defer`]).
pub(crate) fn dispatch_method_call(
    conn: &Connection,
    msg: &Message,
    server: &Mutex<ObjectServer>,
) {
    let is_deferred = AtomicBool::new(false);
    let result = invoke_method(conn, msg, server, &is_deferred);
    if is_deferred.load(Ordering::Relaxed) || msg.header.flags.contains(MessageFlags::NO_REPLY_EXPECTED) {
        return;
    }
    let dest = msg.header.sender.as_deref();
    let Ok(reply) = reply_message(conn, msg.header.serial, dest, result) else {
        return;
    };
    drop(conn.send_message(&reply));
}

fn invoke_method(
    conn: &Connection,
    msg: &Message,
    server: &Mutex<ObjectServer>,
    is_deferred: &AtomicBool,
) -> core::result::Result<EncodedBody, MethodError> {
    let path = msg
        .header
        .path
        .as_deref()
        .ok_or_else(|| MethodError::unknown_object("missing object path"))?;
    let member = msg
        .header
        .member
        .as_deref()
        .ok_or_else(|| MethodError::unknown_method("missing member name"))?;
    let iface_name = msg.header.interface.as_deref();

    if iface_name == Some(PEER_IFACE) {
        return match member {
            "Ping" => {
                validate_call_signature(msg, "")?;
                validate_empty_body(msg)?;
                Ok(EncodedBody::empty())
            }
            "GetMachineId" => {
                validate_call_signature(msg, "")?;
                validate_empty_body(msg)?;
                Ok(EncodedBody::encode(&(machine_id(),))?)
            }
            _ => Err(MethodError::unknown_method(format!("unknown Peer method {member}"))),
        };
    }

    if iface_name == Some(INTROSPECTABLE_IFACE) {
        return match member {
            "Introspect" => {
                validate_call_signature(msg, "")?;
                validate_empty_body(msg)?;
                let xml = server.lock().unwrap().introspect(path)?;
                Ok(EncodedBody::encode(&(xml,))?)
            }
            _ => Err(MethodError::unknown_method(format!("unknown Introspectable method {member}"))),
        };
    }

    if iface_name == Some(PROPERTIES_IFACE) {
        return invoke_properties(path, member, msg, server);
    }

    let ctx = CallContext { conn, header: &msg.header, path, is_deferred };
    if let Some(name) = iface_name {
        let (has_obj, iface) = {
            let guard = server.lock().unwrap();
            (guard.has_object(path), guard.get_interface(path, name))
        };
        let iface = match iface {
            Some(i) => i,
            None if !has_obj => return Err(MethodError::unknown_object(format!("No object at {path}"))),
            None => return Err(MethodError::unknown_interface(format!("No interface {name} at {path}"))),
        };
        call_checked(iface.as_ref(), &ctx, member, msg)
    } else {
        let ifaces = server.lock().unwrap().all_interfaces(path);
        if ifaces.is_empty() {
            return Err(MethodError::unknown_object(format!("No object at {path}")));
        }
        for iface in ifaces {
            match call_checked(iface.as_ref(), &ctx, member, msg) {
                Err(err) if err.name == crate::fdo::ERR_UNKNOWN_METHOD && !is_deferred.load(Ordering::Relaxed) => continue,
                other => return other,
            }
        }
        Err(MethodError::unknown_method(format!("unknown method {member} at {path}")))
    }
}

fn validate_call_signature(msg: &Message, expected: &str) -> core::result::Result<(), MethodError> {
    let actual = msg.header.signature.as_str();
    if actual != expected {
        return Err(MethodError::invalid_args(format!(
            "signature mismatch: expected {expected:?}, got {actual:?}"
        )));
    }
    Ok(())
}

fn validate_empty_body(msg: &Message) -> core::result::Result<(), MethodError> {
    if !msg.body_bytes().is_empty() {
        return Err(MethodError::invalid_args("unexpected trailing argument bytes"));
    }
    Ok(())
}

fn call_checked(
    iface: &dyn Interface,
    ctx: &CallContext<'_>,
    member: &str,
    msg: &Message,
) -> core::result::Result<EncodedBody, MethodError> {
    if let Some(expected) = iface.expected_method_signature(member) {
        validate_call_signature(msg, expected)?;
    }
    let mut dec = msg.decoder();
    let reply = iface.call(ctx, member, &mut dec)?;
    if dec.remaining() != 0 {
        return Err(MethodError::invalid_args(format!(
            "{} trailing unconsumed argument byte(s) in {member}",
            dec.remaining()
        )));
    }
    Ok(reply)
}

fn invoke_properties(
    path: &str,
    member: &str,
    msg: &Message,
    server: &Mutex<ObjectServer>,
) -> core::result::Result<EncodedBody, MethodError> {
    let mut dec = msg.decoder();
    match member {
        "Get" => {
            validate_call_signature(msg, "ss")?;
            let target_iface = String::decode(&mut dec)?;
            let prop_name = String::decode(&mut dec)?;
            if dec.remaining() != 0 {
                return Err(MethodError::invalid_args("trailing bytes in Properties.Get"));
            }
            let iface = lookup_iface_for_props(server, path, &target_iface)?;
            let val = iface
                .get_property(&prop_name)
                .ok_or_else(|| MethodError::unknown_property(format!("unknown property {prop_name}")))??;
            Ok(EncodedBody::encode(&(val,))?)
        }
        "Set" => {
            validate_call_signature(msg, "ssv")?;
            let target_iface = String::decode(&mut dec)?;
            let prop_name = String::decode(&mut dec)?;
            let val = Value::decode(&mut dec)?;
            if dec.remaining() != 0 {
                return Err(MethodError::invalid_args("trailing bytes in Properties.Set"));
            }
            let iface = lookup_iface_for_props(server, path, &target_iface)?;
            match iface.set_property(&prop_name, val) {
                Some(res) => {
                    res?;
                    Ok(EncodedBody::empty())
                }
                None if iface.get_property(&prop_name).is_some() => {
                    Err(MethodError::property_read_only(format!("property {prop_name} is read-only")))
                }
                None => Err(MethodError::unknown_property(format!("unknown property {prop_name}"))),
            }
        }
        "GetAll" => {
            validate_call_signature(msg, "s")?;
            let target_iface = String::decode(&mut dec)?;
            if dec.remaining() != 0 {
                return Err(MethodError::invalid_args("trailing bytes in Properties.GetAll"));
            }
            let mut out = VarDict::new();
            if target_iface.is_empty() {
                let ifaces = server.lock().unwrap().all_interfaces(path);
                if ifaces.is_empty() {
                    return Err(MethodError::unknown_object(format!("No object at {path}")));
                }
                for iface in ifaces {
                    iface.get_all_properties(&mut out);
                }
            } else {
                let iface = lookup_iface_for_props(server, path, &target_iface)?;
                iface.get_all_properties(&mut out);
            }
            Ok(EncodedBody::encode(&(out,))?)
        }
        _ => Err(MethodError::unknown_method(format!("unknown Properties method {member}"))),
    }
}

fn lookup_iface_for_props(
    server: &Mutex<ObjectServer>,
    path: &str,
    iface_name: &str,
) -> core::result::Result<Arc<dyn Interface>, MethodError> {
    let (has_obj, iface) = {
        let guard = server.lock().unwrap();
        (guard.has_object(path), guard.get_interface(path, iface_name))
    };
    match iface {
        Some(i) => Ok(i),
        None if !has_obj => Err(MethodError::unknown_object(format!("No object at {path}"))),
        None => Err(MethodError::unknown_interface(format!(
            "No interface {iface_name} at {path}"
        ))),
    }
}

fn machine_id() -> &'static str {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| {
        for candidate in ["/etc/machine-id", "/var/lib/dbus/machine-id"] {
            if let Ok(raw) = std::fs::read_to_string(candidate) {
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    return trimmed.to_owned();
                }
            }
        }
        "00000000000000000000000000000000".to_owned()
    })
}

#[cfg(test)]
mod introspect_security_tests {
    use super::*;

    struct DummyIface(&'static str);
    impl Interface for DummyIface {
        fn name(&self) -> &'static str { self.0 }
        fn call(
            &self,
            _ctx: &CallContext<'_>,
            member: &str,
            _args: &mut Decoder<'_>,
        ) -> core::result::Result<EncodedBody, MethodError> {
            Err(MethodError::unknown_method(member))
        }
    }

    #[test]
    fn serve_at_rejects_invalid_names_and_escapes_xml() {
        let mut srv = ObjectServer::new();
        assert!(!srv.serve_at("/bad\"/><node name=\"x", DummyIface("dev.rune.Ok")));
        assert!(!srv.serve_at("/ok", DummyIface("dev.rune.Bad\"><x")));
        assert!(srv.serve_at("/ok", DummyIface("dev.rune.Ok")));
        let xml = srv.introspect("/ok").unwrap();
        assert!(xml.contains("<interface name=\"dev.rune.Ok\">"));

        let mut esc = String::new();
        push_xml_escaped(&mut esc, "a&b<c>d\"e'f");
        assert_eq!(esc, "a&amp;b&lt;c&gt;d&quot;e&apos;f");
    }
}
