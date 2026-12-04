import 'package:flutter_test/flutter_test.dart';

import '../../integration_test/helpers/e2e_env.dart';

void main() {
  group('e2eSetting', () {
    test('env value wins', () {
      expect(
        e2eSetting({'E2E_CLAIM_CODE': 'ABC123'}, 'E2E_CLAIM_CODE', 'FROMDEF'),
        'ABC123',
      );
    });

    test('falls back to the define when unset', () {
      expect(e2eSetting({}, 'E2E_CLAIM_CODE', 'FROMDEF'), 'FROMDEF');
    });

    test('empty env value falls back', () {
      expect(
        e2eSetting({'E2E_CLAIM_CODE': ''}, 'E2E_CLAIM_CODE', 'FROMDEF'),
        'FROMDEF',
      );
    });
  });
}
