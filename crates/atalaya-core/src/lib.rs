pub fn add(left: u64, right: u64) -> u64 {
    left + right
}

pub fn directory_name(branch: &str) -> String {
    branch.replace('/', "-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_works() {
        let result = add(2, 2);
        assert_eq!(result, 4);
    }

    #[test]
    fn directory_name_replace_barrers() {
        assert_eq!(directory_name("feature/login"), "feature-login")
    }
}
