//! 把子进程挂进一个「随播放器一起死」的 Job Object。
//!
//! Windows 不会跟着父进程收子进程：播放器被任务管理器结束、崩掉、或者安装程序
//! 覆盖时，后端 pythonw、yaoapp、audiocpp_server 会继续把安装目录里的文件锁着。
//! 下一次覆盖安装就删不掉 `vendor\python`，安装程序报一堆「文件正在使用」的
//! 错误（用户看到的就是「python 相关的问题」），升级直接失败。
//!
//! 挂到 Job 上并打开 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`：播放器无论是正常退出
//! 还是被强杀，系统关掉最后一个句柄时就会把整棵树收掉。Job 成员新建的子进程
//! 也会自动留在同一个 Job 里，所以后端再拉起的 ffmpeg / audiocpp 一样跑不掉。

#![cfg(windows)]

use std::ffi::c_void;
use std::sync::OnceLock;

type Handle = *mut c_void;

const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
const JOBOBJECT_EXTENDED_LIMIT_INFORMATION: u32 = 9;
const PROCESS_SET_QUOTA: u32 = 0x0100;
const PROCESS_TERMINATE: u32 = 0x0001;

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct IoCounters {
    read_operation_count: u64,
    write_operation_count: u64,
    other_operation_count: u64,
    read_transfer_count: u64,
    write_transfer_count: u64,
    other_transfer_count: u64,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct BasicLimit {
    per_process_user_time_limit: i64,
    per_job_user_time_limit: i64,
    limit_flags: u32,
    minimum_working_set_size: usize,
    maximum_working_set_size: usize,
    active_process_limit: u32,
    affinity: usize,
    priority_class: u32,
    scheduling_class: u32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct ExtendedLimit {
    basic: BasicLimit,
    io: IoCounters,
    process_memory_limit: usize,
    job_memory_limit: usize,
    peak_process_memory_used: usize,
    peak_job_memory_used: usize,
}

extern "system" {
    fn CreateJobObjectW(attrs: *mut c_void, name: *const u16) -> Handle;
    fn SetInformationJobObject(job: Handle, class: u32, info: *const c_void, len: u32) -> i32;
    fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
    fn CloseHandle(h: Handle) -> i32;
}

/// 进程内唯一的 Job。句柄故意不关：进程退出时系统自己关，那一下就是收尸信号。
static JOB: OnceLock<usize> = OnceLock::new();

fn job() -> Option<Handle> {
    let h = JOB.get_or_init(|| unsafe {
        let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
        if job.is_null() {
            return 0;
        }
        let mut info = ExtendedLimit::default();
        info.basic.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = SetInformationJobObject(
            job,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            &info as *const _ as *const c_void,
            std::mem::size_of::<ExtendedLimit>() as u32,
        );
        if ok == 0 {
            CloseHandle(job);
            return 0;
        }
        job as usize
    });
    if *h == 0 {
        None
    } else {
        Some(*h as Handle)
    }
}

/// 把刚 spawn 的 pid 挂进来。失败就静默放过——这只是兜底，不影响正常流程。
pub fn attach(pid: u32) {
    let Some(job) = job() else { return };
    unsafe {
        let proc = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
        if proc.is_null() {
            return;
        }
        AssignProcessToJobObject(job, proc);
        CloseHandle(proc);
    }
}