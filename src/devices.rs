//! Диски и флешки через UDisks2 (системная шина D-Bus), без GLib.
//!
//! Тот же сервис, что у Thunar (через GIO), Nautilus и `udisksctl`: подключение
//! без root по правилам polkit, отключение, безопасное извлечение.
//! Если UDisks2 нет, «Устройства» строятся по `/proc/self/mountinfo` (см. `places`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use futures::channel::mpsc;
use zbus::blocking::Connection;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

const SERVICE: &str = "org.freedesktop.UDisks2";
const BLOCK: &str = "org.freedesktop.UDisks2.Block";
const FILESYSTEM: &str = "org.freedesktop.UDisks2.Filesystem";
const ENCRYPTED: &str = "org.freedesktop.UDisks2.Encrypted";
const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
const LOOP: &str = "org.freedesktop.UDisks2.Loop";

/// Раздел с файловой системой или зашифрованный том LUKS для «Устройств».
#[derive(Debug, Clone, PartialEq)]
pub struct Volume {
    /// Объект UDisks2 (`/org/freedesktop/UDisks2/block_devices/sdb1`).
    pub object: String,
    pub device: String,
    pub label: String,
    pub fs_type: String,
    pub size: u64,
    /// Куда смонтирован (первая точка), `None` — не подключён.
    pub mount_point: Option<PathBuf>,
    /// Объект диска, на котором раздел; через него — извлечение.
    pub drive: Option<String>,
    pub removable: bool,
    pub ejectable: bool,
    pub can_power_off: bool,
    pub model: String,
    /// Системный раздел (внутренний диск): для подключения polkit спросит пароль администратора.
    pub system: bool,
    /// Образ диска, подключённый пользователем (`udisksctl loop-setup`, «Подключить образ»).
    pub is_loop: bool,
    /// Зашифрованный том LUKS (заблокированный контейнер или его расшифрованный раздел).
    pub encrypted: bool,
    /// Зашифрованный контейнер сейчас заблокирован (нужно вызвать [`unlock`]).
    pub locked: bool,
    /// Объект расшифрованного устройства (`CleartextDevice`), если контейнер разблокирован.
    pub cleartext_device: Option<String>,
    /// Объект зашифрованного контейнера (`CryptoBackingDevice`), если это расшифрованный том.
    pub crypto_backing: Option<String>,
}

impl Volume {
    /// Имя для боковой панели, как у GIO: метка, иначе «Том 32 ГБ».
    pub fn name(&self) -> String {
        if !self.label.is_empty() {
            return self.label.clone();
        }
        format!(
            "{} {}",
            crate::language::tr("Volume", "Том"),
            crate::model::human_size(self.size)
        )
    }

    pub fn icon(&self) -> &'static str {
        if self.removable {
            "drive-removable-media"
        } else {
            "drive-harddisk"
        }
    }

    /// Можно ли «безопасно извлечь» (флешка, карта, USB-диск, образ).
    pub fn can_eject(&self) -> bool {
        self.removable || self.ejectable || self.can_power_off || self.is_loop
    }
}

type Props = HashMap<String, OwnedValue>;

fn val<'a>(p: &'a Props, k: &str) -> Option<&'a OwnedValue> {
    p.get(k)
}

fn as_bool(p: &Props, k: &str) -> bool {
    val(p, k)
        .and_then(|v| bool::try_from(v).ok())
        .unwrap_or(false)
}

/// Число любой беззнаковой ширины: `Size` — `t` (u64), `SetupByUID` — `u` (u32).
fn as_u64(p: &Props, k: &str) -> u64 {
    let Some(v) = val(p, k) else { return 0 };
    u64::try_from(v)
        .ok()
        .or_else(|| u32::try_from(v).ok().map(u64::from))
        .unwrap_or(0)
}

fn as_string(p: &Props, k: &str) -> String {
    val(p, k)
        .and_then(|v| v.try_clone().ok())
        .and_then(|v| String::try_from(v).ok())
        .unwrap_or_default()
}

fn as_path(p: &Props, k: &str) -> Option<String> {
    let v = val(p, k)?.try_clone().ok()?;
    let path = OwnedObjectPath::try_from(v).ok()?;
    let s = path.as_str().to_string();
    (s != "/").then_some(s)
}

/// `ay` с нулём на конце → строка.
fn bytes_to_string(b: Vec<u8>) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).into_owned()
}

fn as_bytes_string(p: &Props, k: &str) -> String {
    val(p, k)
        .and_then(|v| v.try_clone().ok())
        .and_then(|v| Vec::<u8>::try_from(v).ok())
        .map(bytes_to_string)
        .unwrap_or_default()
}

fn mount_points(p: &Props) -> Vec<PathBuf> {
    val(p, "MountPoints")
        .and_then(|v| v.try_clone().ok())
        .and_then(|v| Vec::<Vec<u8>>::try_from(v).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|b| PathBuf::from(bytes_to_string(b)))
        .collect()
}

fn system_bus() -> Result<Connection, String> {
    Connection::system().map_err(|e| format!("нет системной шины D-Bus: {e}"))
}

/// Все разделы с файловыми системами, которые стоит показать пользователю, как у Thunar:
/// - без служебных (`HintIgnore`: EFI, swap, recovery);
/// - без смонтированных в системные места (`/`, `/home`, `/var`…) — корень и так
///   показан «Файловой системой»;
/// - неподключённые внутренние разделы (например, раздел Windows) и образы,
///   подключённые пользователем, — показываются, их можно подключить щелчком.
pub fn volumes() -> Result<Vec<Volume>, String> {
    let conn = system_bus()?;
    let om = zbus::blocking::fdo::ObjectManagerProxy::builder(&conn)
        .destination(SERVICE)
        .and_then(|b| b.path("/org/freedesktop/UDisks2"))
        .and_then(|b| b.build())
        .map_err(|e| format!("UDisks2 недоступен: {e}"))?;
    let objects = om
        .get_managed_objects()
        .map_err(|e| format!("UDisks2 недоступен: {e}"))?;
    let uid = unsafe { libc::getuid() } as u64;
    Ok(parse_objects(
        &objects
            .into_iter()
            .map(|(p, ifs)| {
                (
                    p.as_str().to_string(),
                    ifs.into_iter()
                        .map(|(n, props)| (n.as_str().to_string(), props))
                        .collect(),
                )
            })
            .collect(),
        uid,
    ))
}

type ObjectMap = HashMap<String, HashMap<String, Props>>;

fn parse_objects(objects: &ObjectMap, uid: u64) -> Vec<Volume> {
    let drives: HashMap<&str, &Props> = objects
        .iter()
        .filter_map(|(path, ifs)| ifs.get(DRIVE).map(|p| (path.as_str(), p)))
        .collect();
    let blocks: HashMap<&str, &Props> = objects
        .iter()
        .filter_map(|(path, ifs)| ifs.get(BLOCK).map(|p| (path.as_str(), p)))
        .collect();

    let mut out: Vec<Volume> = objects
        .iter()
        .filter_map(|(path, ifs)| {
            let block = ifs.get(BLOCK)?;
            // Size 0 — пустой узел (`/dev/loop0` без образа, кардридер без карты).
            if as_bool(block, "HintIgnore") || as_u64(block, "Size") == 0 {
                return None;
            }
            let usage = as_string(block, "IdUsage");
            let enc = ifs.get(ENCRYPTED);
            let is_fs = usage == "filesystem";
            let is_luks = enc.is_some() || usage == "crypto";
            if !is_fs && !is_luks {
                return None;
            }

            // Если это зашифрованный контейнер LUKS и он уже разблокирован в файловую систему,
            // в боковой панели показываем расшифрованный том (чтобы не дублировать строку).
            let cleartext_device = enc.and_then(|e| as_path(e, "CleartextDevice"));
            if is_luks
                && !is_fs
                && let Some(ref ct) = cleartext_device
                && objects
                    .get(ct)
                    .and_then(|m| m.get(BLOCK))
                    .is_some_and(|b| as_string(b, "IdUsage") == "filesystem")
            {
                return None;
            }

            let crypto_backing = as_path(block, "CryptoBackingDevice");
            let encrypted = is_luks || crypto_backing.is_some();
            let locked = is_luks && !is_fs && cleartext_device.is_none();

            let fs = ifs.get(FILESYSTEM);
            let drive_path = as_path(block, "Drive").or_else(|| {
                crypto_backing
                    .as_deref()
                    .and_then(|b| blocks.get(b))
                    .and_then(|b| as_path(b, "Drive"))
            });
            let drive = drive_path.as_deref().and_then(|d| drives.get(d)).copied();
            let removable =
                drive.is_some_and(|d| as_bool(d, "Removable") || as_bool(d, "MediaRemovable"));
            let system = as_bool(block, "HintSystem");
            let mount_point = fs.map(mount_points).and_then(|m| m.into_iter().next());
            if mount_point.as_ref().is_some_and(|m| !user_visible(m)) {
                return None;
            }
            // Образ, подключённый другим пользователем, — не наш.
            let lp = ifs.get(LOOP);
            if lp.is_some_and(|l| as_u64(l, "SetupByUID") != uid) {
                return None;
            }
            let mut label = as_string(block, "IdLabel");
            if label.is_empty() {
                label = as_string(block, "HintName");
            }
            Some(Volume {
                object: path.clone(),
                device: Some(as_bytes_string(block, "PreferredDevice"))
                    .filter(|d| !d.is_empty())
                    .unwrap_or_else(|| as_bytes_string(block, "Device")),
                label,
                fs_type: as_string(block, "IdType"),
                size: as_u64(block, "Size"),
                mount_point,
                drive: drive_path,
                removable,
                ejectable: drive.is_some_and(|d| as_bool(d, "Ejectable")),
                can_power_off: drive.is_some_and(|d| as_bool(d, "CanPowerOff")),
                model: drive
                    .map(|d| {
                        format!("{} {}", as_string(d, "Vendor"), as_string(d, "Model"))
                            .trim()
                            .to_string()
                    })
                    .unwrap_or_default(),
                system,
                is_loop: lp.is_some(),
                encrypted,
                locked,
                cleartext_device,
                crypto_backing,
            })
        })
        .collect();
    out.sort_by(|a, b| a.device.cmp(&b.device));
    out
}

/// Точка монтирования, которую стоит показывать как отдельное устройство (правило GIO).
fn user_visible(m: &std::path::Path) -> bool {
    let home = crate::places::home();
    m.starts_with("/run/media/")
        || m.starts_with("/media/")
        || m.starts_with("/mnt/")
        || (m.starts_with(&home) && m != home)
}

fn no_options() -> HashMap<&'static str, Value<'static>> {
    HashMap::new()
}

/// Текст ошибки UDisks2 без служебного префикса D-Bus.
fn clean(e: zbus::Error) -> String {
    let s = e.to_string();
    let s = s
        .split_once(": ")
        .map(|(_, rest)| rest.to_string())
        .unwrap_or(s);
    if s.contains("NotAuthorized") || s.contains("not authorized") {
        return "нет разрешения (polkit)".into();
    }
    if s.contains("target is busy") || s.contains("DeviceBusy") {
        return "устройство занято: закройте открытые на нём файлы и программы".into();
    }
    s
}

/// Подключает раздел, возвращает точку монтирования (`/run/media/<user>/<метка>`).
pub fn mount(volume: &Volume) -> Result<PathBuf, String> {
    let conn = system_bus()?;
    let reply = conn
        .call_method(
            Some(SERVICE),
            volume.object.as_str(),
            Some(FILESYSTEM),
            "Mount",
            &(no_options(),),
        )
        .map_err(clean)?;
    reply
        .body()
        .deserialize::<String>()
        .map(PathBuf::from)
        .map_err(|e| e.to_string())
}

pub fn unmount(volume: &Volume) -> Result<(), String> {
    let conn = system_bus()?;
    conn.call_method(
        Some(SERVICE),
        volume.object.as_str(),
        Some(FILESYSTEM),
        "Unmount",
        &(no_options(),),
    )
    .map_err(clean)?;
    Ok(())
}

/// «Безопасно извлечь»: отключает все разделы этого диска, затем извлекает
/// носитель или обесточивает USB-устройство — после этого его можно вынимать.
pub fn eject(volume: &Volume, all: &[Volume]) -> Result<(), String> {
    if volume.is_loop {
        // Образ: отключить и отсоединить, как «Извлечь» в GIO.
        if volume.mount_point.is_some() {
            unmount(volume)?;
        }
        let conn = system_bus()?;
        conn.call_method(
            Some(SERVICE),
            volume.object.as_str(),
            Some(LOOP),
            "Delete",
            &(no_options(),),
        )
        .map_err(clean)?;
        return Ok(());
    }
    let Some(drive) = &volume.drive else {
        if volume.mount_point.is_some() || volume.crypto_backing.is_none() {
            unmount(volume)?;
        }
        if let Some(backing) = volume.crypto_backing.as_deref() {
            lock(backing)?;
        }
        return Ok(());
    };
    for v in all
        .iter()
        .filter(|v| v.drive.as_ref() == Some(drive) && v.mount_point.is_some())
    {
        unmount(v)?;
    }
    // Блокируем разблокированные LUKS-контейнеры на этом диске перед отключением питания.
    let mut locked_backings = std::collections::HashSet::new();
    for backing in std::iter::once(volume)
        .chain(all.iter())
        .filter(|v| v.drive.as_ref() == Some(drive))
        .filter_map(|v| v.crypto_backing.as_deref())
    {
        if locked_backings.insert(backing) {
            lock(backing)?;
        }
    }
    let conn = system_bus()?;
    let method = if volume.can_power_off {
        "PowerOff"
    } else {
        "Eject"
    };
    if volume.can_power_off || volume.ejectable {
        conn.call_method(
            Some(SERVICE),
            drive.as_str(),
            Some(DRIVE),
            method,
            &(no_options(),),
        )
        .map_err(clean)?;
    }
    Ok(())
}

/// Разблокирует зашифрованный том LUKS (`org.freedesktop.UDisks2.Encrypted.Unlock`).
/// Возвращает путь объекта расшифрованного устройства (CleartextDevice).
pub fn unlock(object_path: &str, passphrase: &str) -> Result<String, String> {
    let conn = system_bus()?;
    let reply = conn
        .call_method(
            Some(SERVICE),
            object_path,
            Some(ENCRYPTED),
            "Unlock",
            &(passphrase, no_options()),
        )
        .map_err(clean)?;
    reply
        .body()
        .deserialize::<OwnedObjectPath>()
        .map(|p| p.as_str().to_string())
        .map_err(|e| e.to_string())
}

/// Блокирует ранее разблокированный том LUKS (`org.freedesktop.UDisks2.Encrypted.Lock`).
pub fn lock(object_path: &str) -> Result<(), String> {
    let conn = system_bus()?;
    conn.call_method(
        Some(SERVICE),
        object_path,
        Some(ENCRYPTED),
        "Lock",
        &(no_options(),),
    )
    .map_err(clean)?;
    Ok(())
}

type Listener = Box<dyn Fn() -> bool + Send>;

#[derive(Default)]
struct WatcherHub {
    listeners: Mutex<Vec<Listener>>,
}

impl WatcherHub {
    fn add(&self, cb: Listener) {
        self.listeners.lock().unwrap().push(cb);
    }

    fn broadcast(&self) {
        self.listeners.lock().unwrap().retain(|cb| cb());
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.listeners.lock().unwrap().len()
    }
}

fn shared_hub() -> &'static WatcherHub {
    static HUB: OnceLock<WatcherHub> = OnceLock::new();
    HUB.get_or_init(|| {
        let hub = WatcherHub::default();
        std::thread::Builder::new()
            .name("conchy-files-udisks".into())
            .spawn(|| {
                let Ok(conn) = Connection::system() else {
                    return;
                };
                let Ok(rule) = zbus::MatchRule::builder()
                    .msg_type(zbus::message::Type::Signal)
                    .sender(SERVICE)
                    .map(|b| b.build())
                else {
                    return;
                };
                let Ok(iter) =
                    zbus::blocking::MessageIterator::for_match_rule(rule, &conn, Some(64))
                else {
                    return;
                };
                for msg in iter {
                    if msg.is_err() {
                        break;
                    }
                    shared_hub().broadcast();
                }
            })
            .ok();
        hub
    })
}

/// Подписка на сигналы UDisks2 через единый фоновый поток на процесс.
/// Когда возвращённый ресивер удаляется (окно закрылось), подписка автоматически
/// очищается при следующем событии — потоки и D-Bus соединения не текут.
pub fn subscribe() -> mpsc::UnboundedReceiver<()> {
    let (tx, rx) = mpsc::unbounded();
    watch_while(move || tx.unbounded_send(()).is_ok());
    rx
}

/// Подписка на сигналы UDisks2 с колбэком; если он возвращает `false`, подписка снимается.
pub fn watch_while(on_change: impl Fn() -> bool + Send + 'static) {
    shared_hub().add(Box::new(on_change));
}

/// Следит за UDisks2 (устройство подключили, вынули, смонтировали) и вызывает `on_change`.
/// Использует единый фоновый поток и одно системное соединение D-Bus на весь процесс.
pub fn watch(on_change: impl Fn() + Send + 'static) {
    watch_while(move || {
        on_change();
        true
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vol(label: &str, size: u64) -> Volume {
        Volume {
            object: String::new(),
            device: "/dev/sdb1".into(),
            label: label.into(),
            fs_type: "vfat".into(),
            size,
            mount_point: None,
            drive: None,
            removable: true,
            ejectable: false,
            can_power_off: true,
            model: String::new(),
            system: false,
            is_loop: false,
            encrypted: false,
            locked: false,
            cleartext_device: None,
            crypto_backing: None,
        }
    }

    #[test]
    fn watcher_prunes_closed_subscribers() {
        let hub = WatcherHub::default();
        let (tx1, mut rx1) = mpsc::unbounded();
        let (tx2, rx2) = mpsc::unbounded();
        hub.add(Box::new(move || tx1.unbounded_send(()).is_ok()));
        hub.add(Box::new(move || tx2.unbounded_send(()).is_ok()));
        assert_eq!(hub.len(), 2);

        drop(rx2);
        hub.broadcast();
        assert_eq!(hub.len(), 1, "закрытый канал должен удалиться");
        assert!(rx1.try_recv().is_ok());

        drop(rx1);
        hub.broadcast();
        assert_eq!(hub.len(), 0);
    }

    fn prop_str(s: &str) -> OwnedValue {
        OwnedValue::from(zbus::zvariant::Str::from(s))
    }

    fn prop_bytes(b: &[u8]) -> OwnedValue {
        Value::from(b.to_vec()).try_into().unwrap()
    }

    fn prop_path(p: &str) -> OwnedValue {
        Value::from(OwnedObjectPath::try_from(p).unwrap())
            .try_into()
            .unwrap()
    }

    #[test]
    fn parses_locked_and_unlocked_luks_volumes() {
        let drive_path = "/org/freedesktop/UDisks2/drives/usb0";
        let luks_path = "/org/freedesktop/UDisks2/block_devices/sdb1";
        let dm_path = "/org/freedesktop/UDisks2/block_devices/dm_2d0";

        let mut drive_props = Props::new();
        drive_props.insert("Removable".into(), OwnedValue::from(true));
        drive_props.insert("CanPowerOff".into(), OwnedValue::from(true));
        drive_props.insert("Vendor".into(), prop_str("SanDisk"));
        drive_props.insert("Model".into(), prop_str("Extreme"));

        let mut luks_block = Props::new();
        luks_block.insert("IdUsage".into(), prop_str("crypto"));
        luks_block.insert("IdType".into(), prop_str("crypto_LUKS"));
        luks_block.insert("IdLabel".into(), prop_str("Vault"));
        luks_block.insert("Size".into(), OwnedValue::from(16u64 << 30));
        luks_block.insert("Device".into(), prop_bytes(b"/dev/sdb1\0"));
        luks_block.insert("Drive".into(), prop_path(drive_path));

        let mut enc_locked = Props::new();
        enc_locked.insert("CleartextDevice".into(), prop_path("/"));

        let mut objects = ObjectMap::new();
        objects.insert(
            drive_path.into(),
            HashMap::from([(DRIVE.into(), drive_props.clone())]),
        );
        objects.insert(
            luks_path.into(),
            HashMap::from([
                (BLOCK.into(), luks_block.clone()),
                (ENCRYPTED.into(), enc_locked),
            ]),
        );

        let vols = parse_objects(&objects, 1000);
        assert_eq!(vols.len(), 1);
        assert_eq!(vols[0].object, luks_path);
        assert_eq!(vols[0].label, "Vault");
        assert!(vols[0].encrypted && vols[0].locked);
        assert!(vols[0].cleartext_device.is_none());
        assert!(vols[0].removable && vols[0].can_eject());

        // Теперь разблокированный том: у контейнера CleartextDevice указывает на dm-0.
        let mut enc_unlocked = Props::new();
        enc_unlocked.insert("CleartextDevice".into(), prop_path(dm_path));
        objects
            .get_mut(luks_path)
            .unwrap()
            .insert(ENCRYPTED.into(), enc_unlocked);

        let mut dm_block = Props::new();
        dm_block.insert("IdUsage".into(), prop_str("filesystem"));
        dm_block.insert("IdType".into(), prop_str("ext4"));
        dm_block.insert("IdLabel".into(), prop_str("SecretFS"));
        dm_block.insert("Size".into(), OwnedValue::from(16u64 << 30));
        dm_block.insert("Device".into(), prop_bytes(b"/dev/dm-0\0"));
        dm_block.insert("Drive".into(), prop_path("/"));
        dm_block.insert("CryptoBackingDevice".into(), prop_path(luks_path));

        objects.insert(
            dm_path.into(),
            HashMap::from([(BLOCK.into(), dm_block), (FILESYSTEM.into(), Props::new())]),
        );

        let vols = parse_objects(&objects, 1000);
        assert_eq!(vols.len(), 1, "заблокированный контейнер не дублируется");
        assert_eq!(vols[0].object, dm_path);
        assert_eq!(vols[0].label, "SecretFS");
        assert!(vols[0].encrypted && !vols[0].locked);
        assert_eq!(vols[0].crypto_backing.as_deref(), Some(luks_path));
        assert!(
            vols[0].removable,
            "свойства диска наследуются от контейнера"
        );
    }

    #[test]
    fn names_like_gio() {
        assert_eq!(vol("ФЛЕШКА", 0).name(), "ФЛЕШКА");
        assert_eq!(
            vol("", 32 << 30).name(),
            crate::language::tr("Volume 32.0 GB", "Том 32.0 ГБ")
        );
        assert!(vol("", 0).can_eject());
        assert_eq!(bytes_to_string(b"/dev/sdb1\0".to_vec()), "/dev/sdb1");
        assert!(user_visible(std::path::Path::new("/run/media/u/USB")));
        assert!(
            !user_visible(std::path::Path::new("/"))
                && !user_visible(std::path::Path::new("/var/log"))
        );
    }

    #[test]
    fn lists_volumes_if_udisks_is_running() {
        // На машине без UDisks2 (CI) просто проверяем, что ошибка, а не паника.
        match volumes() {
            Ok(v) => assert!(v.iter().all(|v| !v.object.is_empty())),
            Err(e) => assert!(!e.is_empty()),
        }
    }
}
