Feature: Expired holds
  TigerBeetle voids a hold when its timeout passes. Posting it afterwards is
  refused with TransactionNotPending; voiding it returns the voided hold. The
  answer is the same whether the timeout poller or the request records the
  expiry first.

  Scenario: Posting an expired PB deposit is refused and voiding it succeeds
    Given a "health" account exists for holder "hx-s01-ada" with origin IFSC "HDFC0093001" and account number "9093001001"
    When I create a pending deposit of 2000 from IFSC "HDFC0093001" account "9093001001" with timeout 1 second
    And I wait 3 seconds for the timeout poller
    And I attempt to post the pending deposit
    Then the operation fails with "TransactionNotPending"
    And the self contribution should be 0
    And the pending self should be 0
    When I attempt to void the pending deposit
    Then the response is successful
    And the self contribution should be 0

  Scenario: Posting an expired normal-account deposit is refused and voiding it succeeds
    Given a normal account exists for holder "hx-s02-ben"
    When I create a pending deposit of 3000 paisa to the normal account with timeout 1
    And I wait 3 seconds for the timeout poller
    And I attempt to post the normal account deposit
    Then the operation fails with "TransactionNotPending"
    And the normal account balance is 0
    When I attempt to void the normal account deposit
    Then the response is successful
    And the normal account balance is 0

  Scenario: A transfer cannot be posted through the deposit endpoint
    Given a normal account exists for holder "hx-s05-eli"
    And the normal account has balance 5000
    And a "health" account exists for holder "hx-s05-eli" with origin IFSC "HDFC0093005" and account number "9093005001"
    When I create a pending transfer of 1500 paisa from the normal account to the PB account with timeout 120
    And I attempt to post the transfer through the normal deposit endpoint
    Then the operation fails with "TransactionNotFound"
    When I void the pending transfer
    Then the transfer status field is "voided"
    And the normal account balance is 5000
    And the PB account others-pool balance is 0

  Scenario: The PB-side leg of a transfer cannot be posted through the deposit endpoint
    Given a normal account exists for holder "hx-s06-fay"
    And the normal account has balance 5000
    And a "health" account exists for holder "hx-s06-fay" with origin IFSC "HDFC0093006" and account number "9093006001"
    When I create a pending transfer of 1500 paisa from the normal account to the PB account with timeout 120
    And I attempt to post the transfer's PB-side leg through the PB deposit endpoint
    Then the operation fails with "TransactionNotFound"
    And the PB account others-pool balance is 0
    When I void the pending transfer
    Then the transfer status field is "voided"
    And the normal account balance is 5000
    And the PB account others-pool balance is 0

  Scenario: A deposit cannot be posted through the transfer endpoint
    Given a normal account exists for holder "hx-s07-gus"
    When I create a pending deposit of 3000 paisa to the normal account with timeout 120
    And I attempt to post the normal account deposit through the transfer endpoint
    Then the operation fails with "TransactionNotFound"
    And the normal account balance is 0
    When I attempt to void the normal account deposit
    Then the response is successful
    And the normal account balance is 0

  Scenario: Posting an expired transfer is refused and voiding it succeeds
    Given a normal account exists for holder "hx-s03-cat"
    And the normal account has balance 5000
    And a "health" account exists for holder "hx-s03-cat" with origin IFSC "HDFC0093003" and account number "9093003001"
    When I create a pending transfer of 1500 paisa from the normal account to the PB account with timeout 1
    And I wait 3 seconds for the timeout poller
    And I post the pending transfer
    Then the operation fails with "TransactionNotPending"
    And the normal account balance is 5000
    And the PB account others-pool balance is 0
    When I void the pending transfer
    Then the transfer status field is "voided"

  Scenario: Posting an expired refund is refused and voiding it succeeds
    Given a normal account exists for holder "hx-s04-dan"
    And the normal account has balance 30000
    And a "health" account exists for holder "hx-s04-dan" with origin IFSC "HDFC0093004" and account number "9093004001"
    When I transfer 30000 paisa from the normal account to the PB account
    And I pay 30000 to merchant "HOSP40" with MCC "8062" described as "expired-refund"
    And I initiate a pending refund of 10000 paisa from the last payment with timeout 1 second
    And I wait 3 seconds for the timeout poller
    And I post the pending refund
    Then the refund fails with "TransactionNotPending"
    And the refund of the last payment has status "voided"
    When I void the pending refund
    Then the refund is successful
    And the refund status is "voided"
    And the remaining refundable amount is 30000
