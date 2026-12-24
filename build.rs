//! 编译期把前端构建产物 `web/vite-app/dist/` 打包进二进制。
//!
//! 生成 `$OUT_DIR/embedded_web.rs`，由 `src/web.rs` 引入并在运行期提供静态资源与 SPA fallback。
//! 如果 dist 目录不存在（例如只跑 `cargo check` 的纯后端环境），生成空表，仍可编译；
//! 运行期会返回提示而非崩溃。
use std::env;
use std::fs;
use std::path::Path;

fn collect(dir: &Path, root: &Path, out: &mut Vec<(String, String)>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect(&p, root, out);
        } else if p.is_file() {
            if let Ok(rel) = p.strip_prefix(root) {
                let rel = rel.to_string_lossy().replace('\\', "/");
                out.push((rel, p.to_string_lossy().to_string()));
            }
        }
    }
}

fn main() {
    let manifest_dir = env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_string());
    let dist = Path::new(&manifest_dir).join("web/vite-app/dist");
    let out_dir = env::var("OUT_DIR").unwrap_or_else(|_| ".".to_string());

    println!("cargo:rerun-if-changed=web/vite-app/dist");
    // 目录被移除/重建时 dist 自身 mtime 可能回退，父目录 mtime 一定会变化
    println!("cargo:rerun-if-changed=web/vite-app");
    println!("cargo:rerun-if-changed=build.rs");

    let mut files: Vec<(String, String)> = Vec::new();
    collect(&dist, &dist, &mut files);
    files.sort();

    let mut code = String::from(
        "/// (相对路径, 文件内容) 静态表，由 build.rs 在编译期从 web/vite-app/dist 生成。\n",
    );
    code.push_str("pub static EMBEDDED_WEB: &[(&str, &[u8])] = &[\n");
    for (rel, abs) in &files {
        println!("cargo:rerun-if-changed={abs}");
        code.push_str(&format!("    ({:?}, include_bytes!({:?})),\n", rel, abs));
    }
    code.push_str("];\n");

    if let Err(e) = fs::write(Path::new(&out_dir).join("embedded_web.rs"), code) {
        panic!("写入 embedded_web.rs 失败: {e}");
    }
}
