// core-agent/src/sandbox_win/win_acl.rs
// 自 `core-agent/src/sandbox_win.rs` 拆分而来（阶段 1 · 域 D · 切片 D6）。
// 纯内部模块拆分：Win32 / ACL 逻辑、pub 签名与单测断言与原文件一致。

use std::path::Path;
use std::ffi::c_void;
use super::win_ffi::*;
use super::restore::{Undo};
/// 保证 AppContainer profile 存在并拿到它的 SID。
///
/// 返回 `(sid, 提示)`；真正的失败（策略禁止 AppContainer）走 `Err`，由调用方降级。
pub fn app_container() -> Result<(OwnedSid, Option<String>), String> {
    let name = wide(CONTAINER_NAME);
    let display = wide("Lunac Agent Sandbox");
    let desc = wide("Kernel-enforced sandbox for the Lunac agent shell");
    let mut sid: Psid = std::ptr::null_mut();
    // SAFETY: 实参都是本函数持有的宽字符串；sid 成功后归 OwnedSid 管。
    let hr = unsafe {
        CreateAppContainerProfile(
            name.as_ptr(),
            display.as_ptr(),
            desc.as_ptr(),
            std::ptr::null(),
            0,
            &mut sid,
        )
    };
    if hr >= 0 && !sid.is_null() {
        return Ok((
            OwnedSid {
                raw: sid,
                from_profile: true,
            },
            None,
        ));
    }
    // 已存在是好消息，不是失败：直接派生 SID。
    let mut derived: Psid = std::ptr::null_mut();
    // SAFETY: name 有效；derived 成功后归 OwnedSid 管（LocalFree）。
    let hr2 = unsafe { DeriveAppContainerSidFromAppContainerName(name.as_ptr(), &mut derived) };
    if hr2 < 0 || derived.is_null() {
        return Err(format!(
            "CreateAppContainerProfile hr=0x{hr:08X}, derive hr=0x{hr2:08X}"
        ));
    }
    Ok((
        OwnedSid {
            raw: derived,
            from_profile: false,
        },
        Some("reusing the existing AppContainer profile".into()),
    ))
}

/// 给目录追加一条继承 ACE（只**追加**，从不删别人的 ACE）。
///
/// 返回「把原 DACL 整份写回」这个还原动作 —— 原来那份安全描述符被留着不释放，
/// 还原时直接用，省掉 SDDL 往返（少两步、少两条失败路径）。
pub fn grant_dir(dir: &Path, sid: &OwnedSid, writable: bool) -> Result<Undo, String> {
    let wpath = wide(&dir.display().to_string());
    let mut old_dacl: *mut c_void = std::ptr::null_mut();
    let mut sd: *mut c_void = std::ptr::null_mut();
    // SAFETY: 出参都是局部变量；sd 成功后转成 OwnedSd。
    let rc = unsafe {
        GetNamedSecurityInfoW(
            wpath.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut old_dacl,
            std::ptr::null_mut(),
            &mut sd,
        )
    };
    if rc != 0 {
        return Err(format!("GetNamedSecurityInfoW rc={rc}"));
    }
    let owned = OwnedSd { raw: sd };
    if owned.is_null() {
        return Err("GetNamedSecurityInfoW returned an empty descriptor".into());
    }

    let entry = ExplicitAccessW {
        // 只读（工具链 / 运行时目录）走 `read_exec_access`：编译期常量之外还多一道
        // 运行时断言，写位不可能混进来。
        access_permissions: if writable {
            file_access(true)
        } else {
            read_exec_access()
        },
        access_mode: GRANT_ACCESS,
        inheritance: SUB_CONTAINERS_AND_OBJECTS_INHERIT,
        trustee: TrusteeW {
            multiple_trustee: std::ptr::null_mut(),
            multiple_trustee_operation: 0,
            trustee_form: TRUSTEE_IS_SID,
            trustee_type: TRUSTEE_IS_USER,
            name: sid.as_ptr() as *mut u16,
        },
    };
    let mut new_acl: *mut c_void = std::ptr::null_mut();
    // SAFETY: entry 是 POD；old_dacl 来自上面的 API；new_acl 由 SetEntriesInAclW 分配。
    let rc = unsafe { SetEntriesInAclW(1, &entry, old_dacl, &mut new_acl) };
    if rc != 0 {
        return Err(format!("SetEntriesInAclW rc={rc}"));
    }
    // SAFETY: wpath 在函数内有效；new_acl 归内核在调用期间读取。
    let rc = unsafe {
        SetNamedSecurityInfoW(
            wpath.as_ptr() as *mut u16,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            new_acl,
            std::ptr::null_mut(),
        )
    };
    // SAFETY: new_acl 由 SetEntriesInAclW 分配，本函数独占。
    unsafe {
        LocalFree(new_acl);
    }
    if rc != 0 {
        return Err(format!("SetNamedSecurityInfoW rc={rc}"));
    }
    Ok(Undo::RestoreDacl {
        path: dir.to_path_buf(),
        sd: owned,
    })
}

/// 还原动作：把 DACL 写回成 `sd` 里那份。
pub fn restore_dacl(path: &Path, sd: &OwnedSd) -> Result<(), String> {
    if !path.exists() {
        // 目录已经没了（临时目录被清理），没有 DACL 要还原。
        return Ok(());
    }
    if sd.is_null() {
        return Err("original security descriptor is empty".into());
    }
    let wpath = wide(&path.display().to_string());
    let mut present: i32 = 0;
    let mut dacl: *mut c_void = std::ptr::null_mut();
    let mut defaulted: i32 = 0;
    // SAFETY: sd.raw 由 GetNamedSecurityInfoW 分配，活到本次调用结束。
    let ok = unsafe { GetSecurityDescriptorDacl(sd.raw, &mut present, &mut dacl, &mut defaulted) };
    if ok == 0 {
        return Err("GetSecurityDescriptorDacl failed".into());
    }
    // SAFETY: wpath 在函数内有效；dacl 属于 sd，内核只在调用期间读它。
    let rc = unsafe {
        SetNamedSecurityInfoW(
            wpath.as_ptr() as *mut u16,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            dacl,
            std::ptr::null_mut(),
        )
    };
    if rc != 0 {
        return Err(format!("SetNamedSecurityInfoW rc={rc}"));
    }
    Ok(())
}

/// 受限令牌探针：能不能为当前进程建出一个 `DISABLE_MAX_PRIVILEGE` 的令牌。
pub fn restricted_token_available() -> Result<bool, String> {
    let mut token: Handle = std::ptr::null_mut();
    // SAFETY: GetCurrentProcess 返回伪句柄（不需要关闭）。
    let ok =
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_DUPLICATE, &mut token) };
    if ok == 0 || token.is_null() {
        return Err("OpenProcessToken failed".into());
    }
    let mut restricted: Handle = std::ptr::null_mut();
    // SAFETY: token 有效；restricted 由 API 写入。
    let ok = unsafe {
        CreateRestrictedToken(
            token,
            DISABLE_MAX_PRIVILEGE | LUA_TOKEN,
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            &mut restricted,
        )
    };
    // SAFETY: 两个句柄都由本函数拥有。
    unsafe {
        CloseHandle(token);
        if !restricted.is_null() {
            CloseHandle(restricted);
        }
    }
    Ok(ok != 0 && !restricted.is_null())
}
