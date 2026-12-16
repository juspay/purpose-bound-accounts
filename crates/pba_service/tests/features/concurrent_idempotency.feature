Feature: Requests sent at once with the same idempotency key
  Requests that arrive together with the same key make one transaction, and
  each returns the first one's result, as a retry sent later would. The ones
  that lose are refused on the key's unique index, before any money moves, or
  on a check that sees what the first one changed. Each scenario leaves too
  little for a second transaction, so both kinds of loss are covered.

  @api
  Scenario: PB deposits sent at once with the same key make one deposit
    Given a "health" account exists for holder "ck-dep-01" with origin IFSC "HDFC0081001" and account number "9081001001"
    When 10 concurrent deposits of 1000 from IFSC "HDFC0081001" account "9081001001" are sent with idempotency key "ck-dep-key-1"
    Then all 10 concurrent requests succeed with the same result
    And the self contribution should be 1000

  @api
  Scenario: Normal-account deposits sent at once with the same key make one deposit
    Given a normal account exists for holder "ck-ndep-01"
    When 10 concurrent deposits of 1000 paisa to the normal account are sent with idempotency key "ck-ndep-key-1"
    Then all 10 concurrent requests succeed with the same result
    And the normal account balance is 1000

  @api
  Scenario: Payments sent at once with the same key make one payment
    Given a "health" account exists for holder "ck-pay-01" with origin IFSC "HDFC0081003" and account number "9081003001"
    And the account has 1000 in self-pool and 2000 in others-pool
    When 10 concurrent payments of 2500 to merchant "CKPAY01" with MCC "5912" are sent with idempotency key "ck-pay-key-1"
    Then all 10 concurrent requests succeed with the same result
    And every concurrent payment reports 2500 paid, 2000 from others and 500 from self
    And the self contribution should be 500
    And the others contribution should be 0

  @api
  Scenario: Replaying a payment split across both pools returns both legs
    Given a "health" account exists for holder "ck-pay-02" with origin IFSC "HDFC0081004" and account number "9081004001"
    And the account has 1000 in self-pool and 2000 in others-pool
    When I pay 2500 to merchant "CKPAY02" with MCC "5912" described as "split replay" with idempotency key "ck-pay-key-2"
    And I remember the payment_id
    And I pay 2500 to merchant "CKPAY02" with MCC "5912" described as "split replay" with idempotency key "ck-pay-key-2"
    Then the payment_id should match the remembered payment_id
    And 2000 should come from others-pool
    And 500 should come from self-pool
    And the self contribution should be 500

  @api
  Scenario: PB withdrawals sent at once with the same key make one withdrawal
    Given a "health" account exists for holder "ck-wd-01" with origin IFSC "HDFC0081005" and account number "9081005001"
    And the account has 5000 in self-pool and 0 in others-pool
    When 10 concurrent withdrawals of 3000 are sent with idempotency key "ck-wd-key-1"
    Then all 10 concurrent requests succeed with the same result
    And the self contribution should be 2000

  @api
  Scenario: Normal-account withdrawals sent at once with the same key make one withdrawal
    Given a normal account exists for holder "ck-nwd-01"
    And the normal account has balance 5000
    When 10 concurrent withdrawals of 3000 paisa from the normal account are sent with idempotency key "ck-nwd-key-1"
    Then all 10 concurrent requests succeed with the same result
    And the normal account balance is 2000

  @api
  Scenario: Transfers sent at once with the same key make one transfer
    Given a normal account exists for holder "ck-tr-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "ck-tr-01" with origin IFSC "HDFC0081007" and account number "9081007001"
    When 10 concurrent transfers of 3000 paisa from the normal account to the PB account are sent with idempotency key "ck-tr-key-1"
    Then all 10 concurrent requests succeed with the same result
    And the normal account balance is 2000
    And the PB account others-pool balance is 3000

  @api
  Scenario: Reversals sent at once with the same key make one reversal
    Given a normal account exists for holder "ck-rev-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "ck-rev-01" with origin IFSC "HDFC0081008" and account number "9081008001"
    When I transfer 2000 paisa from the normal account to the PB account
    And 10 concurrent reversals of 1500 paisa from the transfer are sent with idempotency key "ck-rev-key-1"
    Then all 10 concurrent requests succeed with the same result
    And the normal account balance is 4500
    And the PB account others-pool balance is 500
