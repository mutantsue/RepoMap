mod auth;

fn main() {
    let service = auth::AuthService::new();
    service.login("user");
}
