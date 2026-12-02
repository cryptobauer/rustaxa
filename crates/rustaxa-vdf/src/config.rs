//! Standalone VDF difficulty and hash-to-prime parameters.

/// Parameters for clients that configure a VDF independently of DAG sortition.
pub struct VdfConfig {
    pub difficulty_min: u16,
    pub difficulty_max: u16,
    pub difficulty_stale: u16,
    pub lambda_bound: u16,
}

impl VdfConfig {
    /// Stores the supplied parameters without validating a sortition range.
    pub fn new(
        difficulty_min: u16,
        difficulty_max: u16,
        difficulty_stale: u16,
        lambda_bound: u16,
    ) -> Self {
        Self {
            difficulty_min,
            difficulty_max,
            difficulty_stale,
            lambda_bound,
        }
    }

    /// Returns difficulties 0 through 1, stale difficulty 0, and lambda 1500.
    pub fn get_default() -> Self {
        Self::default()
    }
}

impl Default for VdfConfig {
    fn default() -> Self {
        Self {
            difficulty_min: 0,
            difficulty_max: 1,
            difficulty_stale: 0,
            lambda_bound: 1500,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_vdf_config_new() {
        let config = VdfConfig::new(5, 20, 10, 1000);
        assert_eq!(config.difficulty_min, 5);
        assert_eq!(config.difficulty_max, 20);
        assert_eq!(config.difficulty_stale, 10);
        assert_eq!(config.lambda_bound, 1000);
    }

    #[test]
    fn test_vdf_config_default() {
        let config = VdfConfig::get_default();
        assert_eq!(config.difficulty_min, 0);
        assert_eq!(config.difficulty_max, 1);
        assert_eq!(config.difficulty_stale, 0);
        assert_eq!(config.lambda_bound, 1500);
    }
}
