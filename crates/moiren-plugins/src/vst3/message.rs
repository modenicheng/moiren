//! Host-owned VST3 messages and attributes for component/controller communication.

use std::{
    collections::HashMap,
    ffi::{CStr, CString, c_char, c_void},
    ptr,
    sync::{
        Mutex,
        atomic::{AtomicU32, Ordering},
    },
};

use super::abi::*;

#[repr(C)]
struct Message {
    iface: IMessage,
    refs: AtomicU32,
    id: Mutex<Option<CString>>,
    attributes: *mut Attributes,
}

impl Drop for Message {
    fn drop(&mut self) {
        // SAFETY: this message owns one reference to the attributes.
        unsafe { release::<Attributes>(self.attributes.cast()) };
    }
}

#[repr(C)]
struct Attributes {
    iface: IAttributeList,
    refs: AtomicU32,
    values: Mutex<HashMap<CString, Attribute>>,
}

enum Attribute {
    Int(i64),
    Float(f64),
    String(Box<[TChar]>),
    Binary(Box<[u8]>),
}

/// Shared COM `IUnknown` backend for every host-side object in this crate's
/// VST3 module: an object declares its interface `IID` and its refcount
/// cell, and the generic [`query`]/[`add_ref`]/[`release`] fill the first
/// three vtable slots.
pub(super) trait HostInterface {
    const IID: TUID;
    fn refs(&self) -> &AtomicU32;
    /// Heap-backed message objects drop when the count reaches zero.
    /// Instance-owned host objects never free through `release` — the owner
    /// reclaims them after the plugin's final release, so a plugin
    /// over-release cannot turn into a dangling `this`.
    const SELF_FREEING: bool = true;
    /// Whether `query_interface` also answers `FUnknown`. The
    /// parameter-change containers historically answer only their own IID;
    /// keep that contract.
    const ANSWERS_IUNKNOWN: bool = true;
}

impl HostInterface for Message {
    const IID: TUID = I_MESSAGE_IID;
    fn refs(&self) -> &AtomicU32 {
        &self.refs
    }
}

impl HostInterface for Attributes {
    const IID: TUID = I_ATTRIBUTE_LIST_IID;
    fn refs(&self) -> &AtomicU32 {
        &self.refs
    }
}

pub(super) unsafe extern "system" fn query<T: HostInterface>(
    this: *mut c_void,
    iid: *const u8,
    out: *mut *mut c_void,
) -> i32 {
    if this.is_null() || iid.is_null() || out.is_null() {
        return K_INVALID_ARGUMENT;
    }
    // SAFETY: VST3 passes a readable TUID, a writable output and a live object.
    unsafe {
        *out = ptr::null_mut();
        let requested = *iid.cast::<TUID>();
        if requested != T::IID && (!T::ANSWERS_IUNKNOWN || requested != F_UNKNOWN_IID) {
            return K_NO_INTERFACE;
        }
        add_ref::<T>(this);
        *out = this;
    }
    K_RESULT_OK
}

pub(super) unsafe extern "system" fn add_ref<T: HostInterface>(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    // SAFETY: the interface is the first field of a live object of type T.
    unsafe { &*this.cast::<T>() }
        .refs()
        .fetch_add(1, Ordering::Relaxed)
        + 1
}

pub(super) unsafe extern "system" fn release<T: HostInterface>(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    // SAFETY: the interface is the first field of a live object of type T.
    let refs = unsafe { &*this.cast::<T>() }.refs();
    if T::SELF_FREEING {
        // SAFETY: each release consumes one reference to a boxed object of
        // type T; the final reference owns it.
        let remaining = refs.fetch_sub(1, Ordering::AcqRel) - 1;
        if remaining == 0 {
            drop(unsafe { Box::from_raw(this.cast::<T>()) });
        }
        remaining
    } else {
        // Owner-managed host object: deletion is the owner's job, never the
        // refcount's; FUnknown::release reports the new count.
        refs.fetch_sub(1, Ordering::Relaxed).saturating_sub(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_and_attributes_follow_host_abi_and_owned_lifetimes() {
        // SAFETY: each created interface owns one reference. The attributes
        // reference acquired below stays live after the message is released.
        unsafe {
            let message = new_host_instance(I_MESSAGE_IID, I_MESSAGE_IID).cast::<IMessage>();
            let mut unknown = ptr::null_mut();
            assert_eq!(
                query::<Message>(message.cast(), F_UNKNOWN_IID.as_ptr(), &mut unknown),
                K_RESULT_OK
            );
            assert_eq!(unknown, message.cast());
            assert_eq!(release::<Message>(unknown), 1);
            set_message_id(message, c"connect".as_ptr());
            assert_eq!(CStr::from_ptr(message_id(message)), c"connect");
            let attrs = message_attributes(message);
            assert_eq!(add_ref::<Attributes>(attrs.cast()), 2);
            assert_eq!(set_int(attrs, c"number".as_ptr(), -42), K_RESULT_OK);
            let mut number = 0;
            assert_eq!(get_int(attrs, c"number".as_ptr(), &mut number), K_RESULT_OK);
            assert_eq!(number, -42);
            assert_eq!(
                get_float(attrs, c"number".as_ptr(), &mut 0.0),
                K_RESULT_FALSE
            );
            assert_eq!(
                get_int(attrs, c"missing".as_ptr(), &mut number),
                K_RESULT_FALSE
            );
            assert_eq!(set_float(attrs, c"float".as_ptr(), 0.75), K_RESULT_OK);
            let mut value = 0.0;
            assert_eq!(get_float(attrs, c"float".as_ptr(), &mut value), K_RESULT_OK);
            assert_eq!(value, 0.75);
            let text: Vec<_> = "中文𝄞".encode_utf16().chain([0]).collect();
            assert_eq!(
                set_string(attrs, c"text".as_ptr(), text.as_ptr()),
                K_RESULT_OK
            );
            let mut out = [0; 16];
            assert_eq!(
                get_string(attrs, c"text".as_ptr(), out.as_mut_ptr(), 32),
                K_RESULT_OK
            );
            assert_eq!(&out[..text.len()], &text);
            let mut short = [99; 3];
            assert_eq!(
                get_string(attrs, c"text".as_ptr(), short.as_mut_ptr(), 4),
                K_RESULT_OK
            );
            assert_eq!(short, [text[0], 0, 99]);
            assert_eq!(
                get_string(attrs, c"text".as_ptr(), short.as_mut_ptr(), 0),
                K_INVALID_ARGUMENT
            );
            let bytes = [1, 0, 255];
            assert_eq!(
                set_binary(attrs, c"data".as_ptr(), bytes.as_ptr().cast(), 3),
                K_RESULT_OK
            );
            let mut binary = ptr::null();
            let mut len = 0;
            assert_eq!(
                get_binary(attrs, c"data".as_ptr(), &mut binary, &mut len),
                K_RESULT_OK
            );
            assert_eq!(
                std::slice::from_raw_parts(binary.cast::<u8>(), len as usize),
                bytes
            );
            assert_eq!(release::<Message>(message.cast()), 0);
            assert_eq!(get_int(attrs, c"number".as_ptr(), &mut number), K_RESULT_OK);
            assert_eq!(number, -42);
            assert_eq!(release::<Attributes>(attrs.cast()), 0);
            assert!(new_host_instance([1; 16], I_MESSAGE_IID).is_null());
        }
    }

    #[test]
    fn null_this_callbacks_return_safe_defaults() {
        // SAFETY: all callbacks must guard null `this` before dereferencing.
        unsafe {
            let mut out_ptr = ptr::null_mut();
            assert_eq!(
                query::<Message>(ptr::null_mut(), I_MESSAGE_IID.as_ptr(), &mut out_ptr),
                K_INVALID_ARGUMENT
            );
            assert_eq!(add_ref::<Message>(ptr::null_mut()), 0);
            assert_eq!(release::<Message>(ptr::null_mut()), 0);
            assert_eq!(add_ref::<Attributes>(ptr::null_mut()), 0);
            assert_eq!(release::<Attributes>(ptr::null_mut()), 0);

            assert!(message_id(ptr::null_mut()).is_null());
            set_message_id(ptr::null_mut(), c"ignored".as_ptr());
            assert!(message_attributes(ptr::null_mut()).is_null());

            let key = c"k".as_ptr();
            assert_eq!(set_int(ptr::null_mut(), key, 1), K_INVALID_ARGUMENT);
            let mut int_out = 0;
            assert_eq!(
                get_int(ptr::null_mut(), key, &mut int_out),
                K_INVALID_ARGUMENT
            );
            assert_eq!(set_float(ptr::null_mut(), key, 1.0), K_INVALID_ARGUMENT);
            let mut float_out = 0.0;
            assert_eq!(
                get_float(ptr::null_mut(), key, &mut float_out),
                K_INVALID_ARGUMENT
            );
            let text = [0u16];
            assert_eq!(
                set_string(ptr::null_mut(), key, text.as_ptr()),
                K_INVALID_ARGUMENT
            );
            let mut str_out = [0u16; 4];
            assert_eq!(
                get_string(ptr::null_mut(), key, str_out.as_mut_ptr(), 8),
                K_INVALID_ARGUMENT
            );
            let bytes = [1u8, 2u8];
            assert_eq!(
                set_binary(ptr::null_mut(), key, bytes.as_ptr().cast(), 2),
                K_INVALID_ARGUMENT
            );
            let mut bin_out = ptr::null();
            let mut bin_len = 0;
            assert_eq!(
                get_binary(ptr::null_mut(), key, &mut bin_out, &mut bin_len),
                K_INVALID_ARGUMENT
            );
        }
    }
}

fn new_attributes() -> *mut Attributes {
    Box::into_raw(Box::new(Attributes {
        iface: IAttributeList {
            vtable: &ATTRIBUTE_VTABLE,
        },
        refs: AtomicU32::new(1),
        values: Mutex::default(),
    }))
}

pub(super) fn new_host_instance(cid: TUID, iid: TUID) -> *mut c_void {
    match (cid, iid) {
        (I_MESSAGE_IID, I_MESSAGE_IID | F_UNKNOWN_IID) => Box::into_raw(Box::new(Message {
            iface: IMessage {
                vtable: &MESSAGE_VTABLE,
            },
            refs: AtomicU32::new(1),
            id: Mutex::default(),
            attributes: new_attributes(),
        }))
        .cast(),
        (I_ATTRIBUTE_LIST_IID, I_ATTRIBUTE_LIST_IID | F_UNKNOWN_IID) => new_attributes().cast(),
        _ => ptr::null_mut(),
    }
}

static MESSAGE_VTABLE: IMessageVtable = IMessageVtable {
    query_interface: query::<Message>,
    add_ref: add_ref::<Message>,
    release: release::<Message>,
    get_message_id: message_id,
    set_message_id,
    get_attributes: message_attributes,
};

// String and binary getters return pointers valid until the value is replaced
// or the owning interface is released, as in the SDK host implementation.
unsafe extern "system" fn message_id(this: *mut IMessage) -> *const c_char {
    if this.is_null() {
        return ptr::null();
    }
    let message = unsafe { &*this.cast::<Message>() };
    message
        .id
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_deref()
        .map_or(ptr::null(), CStr::as_ptr)
}

unsafe extern "system" fn set_message_id(this: *mut IMessage, id: *const c_char) {
    if this.is_null() {
        return;
    }
    let message = unsafe { &*this.cast::<Message>() };
    *message.id.lock().unwrap_or_else(|p| p.into_inner()) =
        (!id.is_null()).then(|| unsafe { CStr::from_ptr(id).to_owned() });
}

unsafe extern "system" fn message_attributes(this: *mut IMessage) -> *mut IAttributeList {
    if this.is_null() {
        return ptr::null_mut();
    }
    // The message retains ownership. Plugins can add_ref to keep it longer.
    unsafe { (*this.cast::<Message>()).attributes.cast() }
}

static ATTRIBUTE_VTABLE: IAttributeListVtable = IAttributeListVtable {
    query_interface: query::<Attributes>,
    add_ref: add_ref::<Attributes>,
    release: release::<Attributes>,
    set_int,
    get_int,
    set_float,
    get_float,
    set_string,
    get_string,
    set_binary,
    get_binary,
};

// SAFETY: callbacks supply live `this` and a readable, NUL-terminated key.
unsafe fn set(this: *mut IAttributeList, key: *const c_char, value: Attribute) -> i32 {
    if this.is_null() || key.is_null() {
        return K_INVALID_ARGUMENT;
    }
    let attrs = unsafe { &*this.cast::<Attributes>() };
    let key = unsafe { CStr::from_ptr(key) };
    attrs
        .values
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(key.to_owned(), value);
    K_RESULT_OK
}

// SAFETY: same input contract as `set`; `read` writes into validated outputs.
unsafe fn get(
    this: *mut IAttributeList,
    key: *const c_char,
    read: impl FnOnce(&Attribute) -> i32,
) -> i32 {
    if this.is_null() || key.is_null() {
        return K_INVALID_ARGUMENT;
    }
    let attrs = unsafe { &*this.cast::<Attributes>() };
    let key = unsafe { CStr::from_ptr(key) };
    attrs
        .values
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(key)
        .map_or(K_RESULT_FALSE, read)
}

macro_rules! scalar_accessors {
    ($set:ident, $get:ident, $variant:ident, $ty:ty) => {
        unsafe extern "system" fn $set(
            this: *mut IAttributeList,
            key: *const c_char,
            value: $ty,
        ) -> i32 {
            if this.is_null() || key.is_null() {
                return K_INVALID_ARGUMENT;
            }
            unsafe { set(this, key, Attribute::$variant(value)) }
        }
        unsafe extern "system" fn $get(
            this: *mut IAttributeList,
            key: *const c_char,
            out: *mut $ty,
        ) -> i32 {
            if this.is_null() || key.is_null() || out.is_null() {
                return K_INVALID_ARGUMENT;
            }
            unsafe {
                get(this, key, |value| match value {
                    Attribute::$variant(value) => {
                        *out = *value;
                        K_RESULT_OK
                    }
                    _ => K_RESULT_FALSE,
                })
            }
        }
    };
}

scalar_accessors!(set_int, get_int, Int, i64);
scalar_accessors!(set_float, get_float, Float, f64);

unsafe extern "system" fn set_string(
    this: *mut IAttributeList,
    key: *const c_char,
    text: *const TChar,
) -> i32 {
    if this.is_null() || text.is_null() || key.is_null() {
        return K_INVALID_ARGUMENT;
    }
    // SAFETY: the ABI requires a NUL-terminated UTF-16 input.
    let mut len = 0;
    while unsafe { *text.add(len) } != 0 {
        len += 1;
    }
    let text = unsafe { std::slice::from_raw_parts(text, len) }.into();
    unsafe { set(this, key, Attribute::String(text)) }
}

unsafe extern "system" fn get_string(
    this: *mut IAttributeList,
    key: *const c_char,
    out: *mut TChar,
    size_bytes: u32,
) -> i32 {
    let capacity = size_bytes as usize / size_of::<TChar>();
    if this.is_null() || key.is_null() || out.is_null() || capacity == 0 {
        return K_INVALID_ARGUMENT;
    }
    unsafe {
        get(this, key, |value| match value {
            Attribute::String(text) => {
                let len = text.len().min(capacity - 1);
                ptr::copy_nonoverlapping(text.as_ptr(), out, len);
                *out.add(len) = 0;
                K_RESULT_OK
            }
            _ => K_RESULT_FALSE,
        })
    }
}

unsafe extern "system" fn set_binary(
    this: *mut IAttributeList,
    key: *const c_char,
    data: *const c_void,
    size_bytes: u32,
) -> i32 {
    if this.is_null()
        || (data.is_null() && size_bytes != 0)
        || key.is_null()
        || size_bytes as usize > isize::MAX as usize
    {
        return K_INVALID_ARGUMENT;
    }
    let bytes = if size_bytes == 0 {
        Box::default()
    } else {
        // SAFETY: the caller supplies `size_bytes` readable bytes.
        unsafe { std::slice::from_raw_parts(data.cast::<u8>(), size_bytes as usize) }.into()
    };
    unsafe { set(this, key, Attribute::Binary(bytes)) }
}

unsafe extern "system" fn get_binary(
    this: *mut IAttributeList,
    key: *const c_char,
    out: *mut *const c_void,
    size_bytes: *mut u32,
) -> i32 {
    if this.is_null() || key.is_null() || out.is_null() || size_bytes.is_null() {
        return K_INVALID_ARGUMENT;
    }
    unsafe {
        *out = ptr::null();
        *size_bytes = 0;
        get(this, key, |value| match value {
            Attribute::Binary(bytes) => {
                *out = bytes.as_ptr().cast();
                *size_bytes = bytes.len() as u32;
                K_RESULT_OK
            }
            _ => K_RESULT_FALSE,
        })
    }
}
