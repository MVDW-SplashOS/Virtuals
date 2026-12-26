//! Writes the settings of UEFI with the keys of Secure Boot to a file, to look at them with other programs.
fn main() {
    std::fs::write(std::env::args().nth(1).expect("a file"), splash_virtuals::firmware::variables(true)).unwrap();
}
