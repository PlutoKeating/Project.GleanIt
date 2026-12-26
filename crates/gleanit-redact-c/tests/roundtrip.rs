//! 从 C 接口走一遍抹除与还原。

use std::ffi::{CStr, CString};

use gleanit_redact_c::{gleanit_redact_call, gleanit_redact_free};

fn call(request: &str) -> Result<String, Box<dyn std::error::Error>> {
    let request = CString::new(request)?;
    // SAFETY: `request` 是有效的 C 字符串；返回值读完就放，只放一次。
    unsafe {
        let answer = gleanit_redact_call(request.as_ptr());
        let text = CStr::from_ptr(answer).to_str().map(String::from);
        gleanit_redact_free(answer);
        Ok(text?)
    }
}

#[test]
fn text_crosses_the_c_boundary_and_errors_are_readable() -> Result<(), Box<dyn std::error::Error>> {
    let answer = call(r#"{"op":"redact","texts":["电话 13812345678"]}"#)?;
    assert!(answer.contains("⟦PHONE_1⟧") && answer.contains("13812345678"));
    assert_eq!(call("不是 JSON")?, r#"{"error":"bad_request"}"#);
    // SAFETY: 空指针是允许的输入。
    unsafe {
        assert!(gleanit_redact_call(std::ptr::null()).is_null());
        gleanit_redact_free(std::ptr::null_mut());
    }
    Ok(())
}
