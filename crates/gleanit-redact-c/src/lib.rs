//! `gleanit-redact` 的 C 接口，供 Kotlin、Swift、C# 等语言调用。
//!
//! 只有两个函数：`gleanit_redact_call` 与 `gleanit_redact_free`，声明在
//! `include/gleanit_redact.h`，请求与回答的写法见 `spec/redaction.md` 第 6 节。

use std::ffi::{CStr, CString, c_char};

/// 处理一次请求。`request` 是以 NUL 结尾的 UTF-8 JSON；返回值也是，用完交给
/// `gleanit_redact_free`。`request` 为空指针时返回空指针。
///
/// # Safety
///
/// `request` 要么是空指针，要么指向一段以 NUL 结尾、调用期间不变的内存。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gleanit_redact_call(request: *const c_char) -> *mut c_char {
    if request.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: 非空；调用方保证它以 NUL 结尾且调用期间不变。
    let request = unsafe { CStr::from_ptr(request) };
    // 不是 UTF-8 时按空请求处理，得到 `bad_request`。
    let answer = gleanit_redact::call(request.to_str().unwrap_or_default());
    // JSON 里的 NUL 总是写成 \u0000，这里不会失败。
    CString::new(answer).map_or(std::ptr::null_mut(), CString::into_raw)
}

/// 放掉 `gleanit_redact_call` 的返回值。空指针不做事。
///
/// # Safety
///
/// `answer` 只能是 `gleanit_redact_call` 的返回值，而且只放一次。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gleanit_redact_free(answer: *mut c_char) {
    if !answer.is_null() {
        // SAFETY: 调用方保证它来自 `CString::into_raw` 且只放一次。
        drop(unsafe { CString::from_raw(answer) });
    }
}
