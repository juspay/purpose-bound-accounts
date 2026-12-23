// Embed new migrations: `sqlx::migrate!` in main.rs reads the directory at
// compile time, and cargo doesn't watch it without this.
fn main() {
    println!("cargo:rerun-if-changed=src/db/migrations");
}
