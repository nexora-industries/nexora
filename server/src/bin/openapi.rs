fn main() {
    println!("{}", nexora::api().1.to_pretty_json().unwrap());
}
