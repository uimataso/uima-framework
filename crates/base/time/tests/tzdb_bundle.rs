// Tests that `tzdb-bundle-always` builds the tz database into the binary, for an
// image without `/usr/share/zoneinfo`. It sits here, apart from the modules, as it
// builds only with the feature on.
#![cfg(feature = "tzdb-bundle-always")]

use uima_testing::check;
use uima_time::jiff::tz::TimeZoneDatabase;

#[test]
fn the_bundled_database_has_the_zones() {
    check!(TimeZoneDatabase::bundled().get("Asia/Taipei").is_ok());
}
