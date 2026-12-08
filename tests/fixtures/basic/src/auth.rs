pub struct AuthService;

impl AuthService {
    pub fn new() -> Self {
        AuthService
    }

    pub fn login(&self, user: &str) -> bool {
        verify(user)
    }
}

fn verify(user: &str) -> bool {
    !user.is_empty()
}
