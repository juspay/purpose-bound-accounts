Feature: Reversal of normal → PB transfers

  Scenario: Full reversal restores source balance and decrements others-pool
    Given a normal account exists for holder "rev-alice-01"
    And the normal account has balance 10000
    And a "health" account exists for holder "rev-alice-01" with origin IFSC "HDFC0021001" and account number "9021001001"
    When I transfer 5000 paisa from the normal account to the PB account
    Then the transfer is successful
    When I reverse 5000 paisa from the transfer
    Then the reversal is successful
    And the reversal status field is "posted"
    And the normal account balance is 10000
    And the PB account others-pool balance is 0

  Scenario: Partial reversal moves only the requested amount
    Given a normal account exists for holder "rev-bob-01"
    And the normal account has balance 10000
    And a "education" account exists for holder "rev-bob-01" with origin IFSC "HDFC0022002" and account number "9022002001"
    When I transfer 5000 paisa from the normal account to the PB account
    Then the transfer is successful
    When I reverse 3000 paisa from the transfer
    Then the reversal is successful
    And the normal account balance is 8000
    And the PB account others-pool balance is 2000

  Scenario: Pending transfer cannot be reversed
    Given a normal account exists for holder "rev-carla-01"
    And the normal account has balance 5000
    And a "food" account exists for holder "rev-carla-01" with origin IFSC "HDFC0023003" and account number "9023003001"
    When I create a pending transfer of 1500 paisa from the normal account to the PB account with timeout 120
    And I attempt to reverse 1500 paisa from the transfer
    Then the reversal fails with "TransferNotReversible" reason "not_posted"

  Scenario: Reversal amount above original is rejected
    Given a normal account exists for holder "rev-eve-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-eve-01" with origin IFSC "HDFC0025005" and account number "9025005001"
    When I transfer 1000 paisa from the normal account to the PB account
    And I attempt to reverse 1001 paisa from the transfer
    Then the reversal fails with "ReversalAmountInvalid"

  Scenario: Reversal amount of zero is rejected
    Given a normal account exists for holder "rev-flo-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-flo-01" with origin IFSC "HDFC0026006" and account number "9026006001"
    When I transfer 1000 paisa from the normal account to the PB account
    And I attempt to reverse 0 paisa from the transfer
    Then the reversal fails with "ReversalAmountInvalid"

  Scenario: Insufficient others-pool balance rejects full reversal
    Given a normal account exists for holder "rev-gus-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-gus-01" with origin IFSC "HDFC0027007" and account number "9027007001"
    When I transfer 1000 paisa from the normal account to the PB account
    And I pay 700 paisa to merchant "HOSP01" with MCC "8062"
    And I attempt to reverse 1000 paisa from the transfer
    Then the reversal fails with "InsufficientFunds"
    And the reversal available balance is 300
    When I reverse 300 paisa from the transfer
    Then the reversal is successful
    And the PB account others-pool balance is 0

  Scenario: Source normal account frozen rejects reversal
    Given a normal account exists for holder "rev-han-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-han-01" with origin IFSC "HDFC0028008" and account number "9028008001"
    When I transfer 1000 paisa from the normal account to the PB account
    And I freeze the normal account
    And I attempt to reverse 1000 paisa from the transfer
    Then the reversal fails with "AccountNotActive"
    And the error message contains "Normal account not active"

  Scenario: Destination PB account frozen rejects reversal, reactivation allows retry
    Given a normal account exists for holder "rev-ivy-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-ivy-01" with origin IFSC "HDFC0029009" and account number "9029009001"
    When I transfer 1000 paisa from the normal account to the PB account
    And I freeze the PB account
    And I attempt to reverse 1000 paisa from the transfer
    Then the reversal fails with "AccountNotActive"
    And the error message contains "PB account not active"
    When I reactivate the PB account
    And I reverse 1000 paisa from the transfer
    Then the reversal is successful

  Scenario: Idempotency replay returns the same reversal
    Given a normal account exists for holder "rev-jay-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-jay-01" with origin IFSC "HDFC0030001" and account number "9030001001"
    When I transfer 1500 paisa from the normal account to the PB account
    And I reverse 1500 paisa from the transfer with idempotency key "rev-jay-key-1"
    Then the reversal is successful
    When I reverse 1500 paisa from the transfer with idempotency key "rev-jay-key-1"
    Then the reversal is successful

  Scenario: Same idempotency key with a different reversal amount is refused
    Given a normal account exists for holder "rev-ian-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-ian-01" with origin IFSC "HDFC0031010" and account number "9031010001"
    When I transfer 3000 paisa from the normal account to the PB account
    And I reverse 1000 paisa from the transfer with idempotency key "rev-ian-key-1"
    Then the reversal is successful
    When I reverse 2000 paisa from the transfer with idempotency key "rev-ian-key-1"
    Then the reversal fails with "IdempotencyKeyConflict"
    And the error message contains "amount differs"
    And the normal account balance is 3000

  Scenario: Same idempotency key on a different transfer is refused
    Given a normal account exists for holder "rev-jon-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-jon-01" with origin IFSC "HDFC0031011" and account number "9031011001"
    When I transfer 1000 paisa from the normal account to the PB account
    And I reverse 500 paisa from the transfer with idempotency key "rev-jon-key-1"
    Then the reversal is successful
    When I transfer 1000 paisa from the normal account to the PB account
    And I reverse 500 paisa from the transfer with idempotency key "rev-jon-key-1"
    Then the reversal fails with "IdempotencyKeyConflict"
    And the error message contains "original transaction differs"
    And the normal account balance is 3500

  Scenario: Idempotency key already used by a transfer is refused
    Given a normal account exists for holder "rev-kim-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-kim-01" with origin IFSC "HDFC0031012" and account number "9031012001"
    When I transfer 1000 paisa from the normal account to the PB account with idempotency key "rev-kim-key-1"
    And I reverse 500 paisa from the transfer with idempotency key "rev-kim-key-1"
    Then the reversal fails with "IdempotencyKeyConflict"
    And the error message contains "different operation"
    And the normal account balance is 4000

  Scenario: Wrong source account in URL returns not-found
    Given a normal account exists for holder "rev-kay-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-kay-01" with origin IFSC "HDFC0031001" and account number "9031001001"
    When I transfer 1000 paisa from the normal account to the PB account
    And I switch the current normal account to a fresh holder "rev-kay-02"
    And I attempt to reverse 1000 paisa from the transfer
    Then the reversal fails with "TransactionNotFound"

  Scenario: Reversal row itself cannot be reversed
    Given a normal account exists for holder "rev-lou-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-lou-01" with origin IFSC "HDFC0032001" and account number "9032001001"
    When I transfer 1000 paisa from the normal account to the PB account
    And I reverse 1000 paisa from the transfer
    Then the reversal is successful
    When I treat the reversal row as the current transfer
    And I attempt to reverse 1000 paisa from the transfer
    Then the reversal fails with "TransferNotReversible" reason "wrong_type"

  Scenario: Both legs visible per-account after reversal
    Given a normal account exists for holder "rev-mia-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-mia-01" with origin IFSC "HDFC0033001" and account number "9033001001"
    When I transfer 1000 paisa from the normal account to the PB account
    And I reverse 1000 paisa from the transfer
    Then the reversal is successful
    And the normal account has at least 2 transactions
    And the PB account has at least 2 transactions

  @api
  Scenario: Concurrent reversals of a transfer reverse it once
    Given a normal account exists for holder "rev-nia-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-nia-01" with origin IFSC "HDFC0036001" and account number "9036001001"
    When I transfer 2000 paisa from the normal account to the PB account
    And 5 concurrent reversals of 2000 paisa are attempted on the last transfer
    Then 1 of the concurrent reversals succeeds
    And the other concurrent reversals fail with "TransferFullyReversed"
    And the normal account balance is 5000
    And the PB account others-pool balance is 0

  @api
  Scenario: Concurrent reversals with the same idempotency key make one reversal
    Given a normal account exists for holder "rev-oto-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-oto-01" with origin IFSC "HDFC0036002" and account number "9036002001"
    When I transfer 3000 paisa from the normal account to the PB account
    And 5 concurrent reversals of 1000 paisa with idempotency key "rev-oto-key-1" are attempted on the last transfer
    Then all concurrent reversals return one reversal
    And the normal account balance is 3000
    And the PB account others-pool balance is 2000

  @api
  Scenario: Two partial reversals succeed; a third over what is left is refused
    Given a normal account exists for holder "rev-pia-01"
    And the normal account has balance 10000
    And a "health" account exists for holder "rev-pia-01" with origin IFSC "HDFC0036003" and account number "9036003001"
    When I transfer 5000 paisa from the normal account to the PB account
    And I reverse 2000 paisa from the transfer
    Then the reversal is successful
    And the reversal leaves 3000 to reverse
    When I reverse 1000 paisa from the transfer
    Then the reversal is successful
    And the reversal leaves 2000 to reverse
    When I attempt to reverse 2500 paisa from the transfer
    Then the reversal fails with "ReversalAmountInvalid"
    And the error message contains "2000 is left to reverse"
    And the normal account balance is 8000
    And the PB account others-pool balance is 2000

  @api
  Scenario: Once the whole amount is reversed, any further reversal is refused
    Given a normal account exists for holder "rev-quin-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-quin-01" with origin IFSC "HDFC0036004" and account number "9036004001"
    When I transfer 2000 paisa from the normal account to the PB account
    And I reverse 500 paisa from the transfer
    Then the reversal is successful
    When I reverse 1500 paisa from the transfer
    Then the reversal is successful
    And the reversal leaves 0 to reverse
    When I attempt to reverse 1 paisa from the transfer
    Then the reversal fails with "TransferFullyReversed"
    And the normal account balance is 5000
    And the PB account others-pool balance is 0

  @api
  Scenario: A voided reversal frees its amount
    Given a normal account exists for holder "rev-ray-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-ray-01" with origin IFSC "HDFC0036005" and account number "9036005001"
    When I transfer 2000 paisa from the normal account to the PB account
    And I initiate a pending reversal of 1500 paisa on the last transfer
    And I attempt to reverse 1000 paisa from the transfer
    Then the reversal fails with "ReversalAmountInvalid"
    And the error message contains "500 is left to reverse"
    When I void the pending reversal
    And I reverse 2000 paisa from the transfer
    Then the reversal is successful
    And the normal account balance is 5000
    And the PB account others-pool balance is 0

  @api
  Scenario: Concurrent partial reversals that together exceed the transfer: one is refused
    Given a normal account exists for holder "rev-sam-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-sam-01" with origin IFSC "HDFC0036006" and account number "9036006001"
    When I transfer 3000 paisa from the normal account to the PB account
    And 2 concurrent reversals of 2000 paisa are attempted on the last transfer
    Then 1 of the concurrent reversals succeeds
    And the other concurrent reversals fail with "ReversalAmountInvalid"
    And the normal account balance is 4000
    And the PB account others-pool balance is 1000

  @api
  Scenario: A replayed reversal reports what is left to reverse now
    Given a normal account exists for holder "rev-tia-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-tia-01" with origin IFSC "HDFC0036007" and account number "9036007001"
    When I transfer 3000 paisa from the normal account to the PB account
    And I reverse 1000 paisa from the transfer with idempotency key "rev-tia-key-1"
    Then the reversal leaves 2000 to reverse
    When I reverse 500 paisa from the transfer
    Then the reversal leaves 1500 to reverse
    When I reverse 1000 paisa from the transfer with idempotency key "rev-tia-key-1"
    Then the reversal is successful
    And the reversal leaves 1500 to reverse
    And the normal account balance is 3500

  # The service has 10 database connections; 20 requests queue for them and
  # for the transfer's row lock.
  @api
  Scenario: More concurrent same-key reversals than database connections still make one reversal
    Given a normal account exists for holder "rev-uma-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-uma-01" with origin IFSC "HDFC0036008" and account number "9036008001"
    When I transfer 3000 paisa from the normal account to the PB account
    And 20 concurrent reversals of 1000 paisa with idempotency key "rev-uma-key-1" are attempted on the last transfer
    Then all concurrent reversals return one reversal
    And the normal account balance is 3000
    And the PB account others-pool balance is 2000

  @api
  Scenario: More concurrent reversals than database connections never reverse more than the transfer
    Given a normal account exists for holder "rev-vic-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-vic-01" with origin IFSC "HDFC0036009" and account number "9036009001"
    When I transfer 5000 paisa from the normal account to the PB account
    And 20 concurrent reversals of 1000 paisa are attempted on the last transfer
    Then 5 of the concurrent reversals succeed
    And the other concurrent reversals fail with "TransferFullyReversed"
    And the normal account balance is 5000
    And the PB account others-pool balance is 0

  # The reversal reads the accounts' status after it gets the transfer's row
  # lock, so a status change made while it waited in the lock queue counts.
  @api
  Scenario: A PB account frozen while a reversal waits for the transfer's lock refuses the reversal
    Given a normal account exists for holder "rev-wes-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-wes-01" with origin IFSC "HDFC0036010" and account number "9036010001"
    When I transfer 3000 paisa from the normal account to the PB account
    And a reversal of 1000 paisa waits for the transfer's row lock while the PB account is frozen
    Then the reversal fails with "AccountNotActive"
    And the error message contains "PB account not active"
    And the PB account others-pool balance is 3000

  @api
  Scenario: A normal account frozen while a reversal waits for the transfer's lock refuses the reversal
    Given a normal account exists for holder "rev-xan-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-xan-01" with origin IFSC "HDFC0036011" and account number "9036011001"
    When I transfer 3000 paisa from the normal account to the PB account
    And a reversal of 1000 paisa waits for the transfer's row lock while the normal account is frozen
    Then the reversal fails with "AccountNotActive"
    And the error message contains "Normal account not active"
    And the PB account others-pool balance is 3000
