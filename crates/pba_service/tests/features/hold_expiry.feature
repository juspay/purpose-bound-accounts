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

  # In the scenarios below TigerBeetle reports the expiry first: the rows are
  # put back to `pending`, out of the poller's reach, after TigerBeetle has
  # expired the hold.

  Scenario: Posting a PB deposit TigerBeetle expired before the poller is refused
    Given a "health" account exists for holder "hx-s08-hal" with origin IFSC "HDFC0093008" and account number "9093008001"
    When I create a pending deposit of 2000 from IFSC "HDFC0093008" account "9093008001" with timeout 1 second
    And I wait 3 seconds for the timeout poller
    And the poller has not yet recorded the expiry of the deposit hold
    And I attempt to post the pending deposit
    Then the operation fails with "TransactionNotPending"
    And the deposit hold has 1 row, all "voided"
    And the self contribution should be 0
    And the pending self should be 0
    When I attempt to void the pending deposit
    Then the response is successful
    And the self contribution should be 0

  Scenario: Voiding a PB deposit TigerBeetle expired before the poller succeeds
    Given a "health" account exists for holder "hx-s09-ivo" with origin IFSC "HDFC0093009" and account number "9093009001"
    When I create a pending deposit of 2500 from IFSC "HDFC0093009" account "9093009001" with timeout 1 second
    And I wait 3 seconds for the timeout poller
    And the poller has not yet recorded the expiry of the deposit hold
    And I attempt to void the pending deposit
    Then the response is successful
    And the deposit hold has 1 row, all "voided"
    And the self contribution should be 0
    And the pending self should be 0

  Scenario: Posting a transfer TigerBeetle expired before the poller is refused
    Given a normal account exists for holder "hx-s10-jon"
    And the normal account has balance 5000
    And a "health" account exists for holder "hx-s10-jon" with origin IFSC "HDFC0093010" and account number "9093010001"
    When I create a pending transfer of 1500 paisa from the normal account to the PB account with timeout 1
    And I wait 3 seconds for the timeout poller
    And the poller has not yet recorded the expiry of the transfer hold
    And I post the pending transfer
    Then the operation fails with "TransactionNotPending"
    And the transfer hold has 2 rows, all "voided"
    And the normal account balance is 5000
    And the PB account others-pool balance is 0
    When I void the pending transfer
    Then the transfer status field is "voided"
    And the normal account balance is 5000
    And the PB account others-pool balance is 0

  Scenario: Posting a split refund TigerBeetle expired before the poller is refused
    Given a "health" account exists for holder "hx-s11-kit" with origin IFSC "HDFC0093011" and account number "9093011001"
    And the account has 30000 in self-pool and 20000 in others-pool
    When I pay 50000 to merchant "HOSP41" with MCC "8062" described as "expired-split-refund"
    And I initiate a pending refund of 40000 paisa from the last payment with timeout 1 second
    Then the refund credited 30000 to self and 10000 to others
    When I wait 3 seconds for the timeout poller
    And the poller has not yet recorded the expiry of the refund hold
    And I post the pending refund
    Then the refund fails with "TransactionNotPending"
    And the refund hold has 2 rows, all "voided"
    And the self contribution should be 0
    And the others contribution should be 0
    And the pending self should be 0
    And the pending others should be 0
    When I void the pending refund
    Then the refund is successful
    And the refund status is "voided"
    And the remaining refundable amount is 50000

  # A refund split across both pools posts or voids as one linked batch: both
  # legs or neither.

  @api
  Scenario: A split refund with one leg voided in TigerBeetle is voided as a whole on post
    Given a "health" account exists for holder "hx-s12-lea" with origin IFSC "HDFC0093012" and account number "9093012001"
    And the account has 30000 in self-pool and 20000 in others-pool
    When I pay 50000 to merchant "HOSP43" with MCC "8062" described as "half-voided-split-refund"
    And I initiate a pending refund of 40000 paisa from the last payment with timeout 120 seconds
    Then the refund credited 30000 to self and 10000 to others
    When TigerBeetle voids the others leg of the refund hold on its own
    And I post the pending refund
    Then the refund fails with "TransactionNotPending"
    And the refund hold has 2 rows, all "voided"
    And the self contribution should be 0
    And the others contribution should be 0
    And the pending self should be 0

  # In the scenarios below TigerBeetle posted the hold but the PG write of the
  # post was lost: the rows are back to `pending` with a timeout that has
  # passed, so the poller finds them. It must record what TigerBeetle did.

  @api
  Scenario: The poller records a PB deposit TigerBeetle posted as posted
    Given a "health" account exists for holder "hx-s13-max" with origin IFSC "HDFC0093013" and account number "9093013001"
    When I create a pending deposit of 2000 from IFSC "HDFC0093013" account "9093013001" with timeout 120 seconds
    And I attempt to post the pending deposit
    Then the response is successful
    When the deposit hold's rows are put back to pending with timeout 1 second
    And I wait 3 seconds for the timeout poller
    Then the deposit hold has 1 row, all "posted"
    And the self contribution should be 2000
    And the pending self should be 0

  @api
  Scenario: The poller records a transfer TigerBeetle posted as posted
    Given a normal account exists for holder "hx-s14-ned"
    And the normal account has balance 5000
    And a "health" account exists for holder "hx-s14-ned" with origin IFSC "HDFC0093014" and account number "9093014001"
    When I create a pending transfer of 1500 paisa from the normal account to the PB account with timeout 120
    And I post the pending transfer
    Then the transfer status field is "posted"
    When the transfer hold's rows are put back to pending with timeout 1 second
    And I wait 3 seconds for the timeout poller
    Then the transfer hold has 2 rows, all "posted"
    And the normal account balance is 3500
    And the PB account others-pool balance is 1500

  @api
  Scenario: The poller records a split refund TigerBeetle posted as settled
    Given a "health" account exists for holder "hx-s15-ola" with origin IFSC "HDFC0093015" and account number "9093015001"
    And the account has 30000 in self-pool and 20000 in others-pool
    When I pay 50000 to merchant "HOSP42" with MCC "8062" described as "lost-post-split-refund"
    And I initiate a pending refund of 40000 paisa from the last payment with timeout 120 seconds
    And I post the pending refund
    Then the refund is successful
    When the refund hold's rows are put back to pending with timeout 1 second
    And I wait 3 seconds for the timeout poller
    Then the refund hold has 2 rows, all "settled"
    And the self contribution should be 30000
    And the others contribution should be 10000
